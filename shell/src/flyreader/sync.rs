use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::thread;
use serde::{Deserialize, Serialize};
use reqwest::blocking::Client;
use reqwest::blocking::multipart;

use super::library::{
    current_time_secs, load_credentials, save_credentials,
    BookMetadata, Credentials, get_books_dir, load_library_db, save_library_db,
};

pub const OAUTH_REDIRECT_PORT: u16 = 51854;

#[derive(Deserialize, Debug)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
}

#[derive(Deserialize, Debug, Clone)]
pub struct GDriveFile {
    pub id: String,
    pub name: String,
    #[serde(rename = "mimeType")]
    pub mime_type: Option<String>,
    pub size: Option<String>,
    pub properties: Option<HashMap<String, String>>,
}

#[derive(Deserialize, Debug)]
struct GDriveFileList {
    files: Vec<GDriveFile>,
}

// -------------------------------------------------------------
// OAuth 2.0 Loopback Auth Server
// -------------------------------------------------------------

pub fn start_auth_server(
    client_id: String,
    client_secret: String,
) -> (String, Receiver<Result<Credentials, String>>) {
    let (tx, rx) = channel();
    let redirect_uri = format!("http://localhost:{}", OAUTH_REDIRECT_PORT);
    let auth_url = format!(
        "https://accounts.google.com/o/oauth2/v2/auth?\
         client_id={}&\
         redirect_uri={}&\
         response_type=code&\
         scope=https://www.googleapis.com/auth/drive.file&\
         access_type=offline&\
         prompt=consent",
        client_id, redirect_uri
    );

    let client_id_clone = client_id.clone();
    let client_secret_clone = client_secret.clone();

    thread::spawn(move || {
        let addr = format!("127.0.0.1:{}", OAUTH_REDIRECT_PORT);
        let listener = match TcpListener::bind(&addr) {
            Ok(l) => l,
            Err(e) => {
                let _ = tx.send(Err(format!("Failed to bind to port {}: {}", OAUTH_REDIRECT_PORT, e)));
                return;
            }
        };

        if let Ok((mut socket, _)) = listener.accept() {
            let mut buffer = [0; 2048];
            if let Ok(n) = socket.read(&mut buffer) {
                let request = String::from_utf8_lossy(&buffer[..n]);
                
                let code = request
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .and_then(|path| {
                        let url_str = format!("http://localhost{}", path);
                        url::Url::parse(&url_str).ok()
                    })
                    .and_then(|url| {
                        url.query_pairs()
                            .find(|(key, _)| key == "code")
                            .map(|(_, val)| val.into_owned())
                    });

                if let Some(auth_code) = code {
                    match exchange_code_for_tokens(&client_id_clone, &client_secret_clone, &auth_code) {
                        Ok(tokens) => {
                            let creds = Credentials {
                                client_id: client_id_clone,
                                client_secret: client_secret_clone,
                                access_token: tokens.access_token,
                                refresh_token: tokens.refresh_token.unwrap_or_default(),
                                expires_at: current_time_secs() + tokens.expires_in,
                            };
                            
                            if let Err(e) = save_credentials(&creds) {
                                let _ = tx.send(Err(format!("Failed to save credentials: {}", e)));
                            } else {
                                let _ = tx.send(Ok(creds));
                            }
                        }
                        Err(e) => {
                            let _ = tx.send(Err(format!("Token exchange failed: {}", e)));
                        }
                    }

                    let response = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n\
                        <!DOCTYPE html>\
                        <html>\
                        <head><title>Authorization Successful</title></head>\
                        <body style=\"font-family: sans-serif; text-align: center; padding-top: 50px; background-color: #242424; color: #ffffff;\">\
                          <h1 style=\"color: #4CAF50;\">Papers / FlyReader Authorized Successfully!</h1>\
                          <p>You can close this window now and return to the application.</p>\
                        </body>\
                        </html>";
                    let _ = socket.write_all(response.as_bytes());
                } else {
                    let response = "HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\nFailed to capture code.";
                    let _ = socket.write_all(response.as_bytes());
                    let _ = tx.send(Err("Failed to parse authorization code.".to_string()));
                }
            }
        }
    });

    (auth_url, rx)
}

fn exchange_code_for_tokens(
    client_id: &str,
    client_secret: &str,
    code: &str,
) -> Result<TokenResponse, String> {
    let client = Client::new();
    let redirect_uri = format!("http://localhost:{}", OAUTH_REDIRECT_PORT);
    let params = [
        ("client_id", client_id),
        ("client_secret", client_secret),
        ("code", code),
        ("redirect_uri", &redirect_uri),
        ("grant_type", "authorization_code"),
    ];

    let res = client
        .post("https://oauth2.googleapis.com/token")
        .form(&params)
        .send()
        .map_err(|e| format!("Request failed: {}", e))?;

    if res.status().is_success() {
        let tokens = res
            .json::<TokenResponse>()
            .map_err(|e| format!("Failed to parse token json: {}", e))?;
        Ok(tokens)
    } else {
        let err_text = res.text().unwrap_or_default();
        Err(format!("OAuth exchange error: {}", err_text))
    }
}

fn refresh_access_token(
    client_id: &str,
    client_secret: &str,
    refresh_token: &str,
) -> Result<TokenResponse, String> {
    let client = Client::new();
    let params = [
        ("client_id", client_id),
        ("client_secret", client_secret),
        ("refresh_token", refresh_token),
        ("grant_type", "refresh_token"),
    ];

    let res = client
        .post("https://oauth2.googleapis.com/token")
        .form(&params)
        .send()
        .map_err(|e| format!("Request failed: {}", e))?;

    if res.status().is_success() {
        let tokens = res
            .json::<TokenResponse>()
            .map_err(|e| format!("Failed to parse refreshed token: {}", e))?;
        Ok(tokens)
    } else {
        let err_text = res.text().unwrap_or_default();
        Err(format!("OAuth refresh error: {}", err_text))
    }
}

pub fn get_valid_token() -> Result<String, String> {
    let mut creds = match load_credentials()? {
        Some(c) => c,
        None => return Err("Not authenticated. Please connect Google Drive.".to_string()),
    };

    let current_time = current_time_secs();
    if creds.expires_at > current_time + 60 {
        return Ok(creds.access_token);
    }

    if creds.refresh_token.is_empty() {
        return Err("OAuth token expired, refresh token missing. Re-authorize.".to_string());
    }

    match refresh_access_token(&creds.client_id, &creds.client_secret, &creds.refresh_token) {
        Ok(tokens) => {
            creds.access_token = tokens.access_token;
            creds.expires_at = current_time + tokens.expires_in;
            if let Some(rt) = tokens.refresh_token {
                if !rt.is_empty() {
                    creds.refresh_token = rt;
                }
            }
            save_credentials(&creds)?;
            Ok(creds.access_token)
        }
        Err(e) => Err(format!("Failed to refresh access token: {}", e)),
    }
}

// -------------------------------------------------------------
// Google Drive REST Client Operations
// -------------------------------------------------------------

pub fn get_or_create_flyreader_folder(token: &str) -> Result<String, String> {
    let client = Client::new();
    let search_query = "name = 'FlyReader' and mimeType = 'application/vnd.google-apps.folder' and trashed = false";
    
    let res = client
        .get("https://www.googleapis.com/drive/v3/files")
        .bearer_auth(token)
        .query(&[("q", search_query), ("fields", "files(id, name, mimeType)")])
        .send()
        .map_err(|e| e.to_string())?;

    if !res.status().is_success() {
        return Err(format!("GDrive query error: {}", res.text().unwrap_or_default()));
    }

    let file_list = res
        .json::<GDriveFileList>()
        .map_err(|e| format!("Parse error: {}", e))?;

    if let Some(folder) = file_list.files.first() {
        return Ok(folder.id.clone());
    }

    let mut body = HashMap::new();
    body.insert("name", "FlyReader");
    body.insert("mimeType", "application/vnd.google-apps.folder");

    let res = client
        .post("https://www.googleapis.com/drive/v3/files")
        .bearer_auth(token)
        .json(&body)
        .send()
        .map_err(|e| e.to_string())?;

    if !res.status().is_success() {
        return Err(format!("GDrive folder create error: {}", res.text().unwrap_or_default()));
    }

    let folder = res
        .json::<GDriveFile>()
        .map_err(|e| e.to_string())?;
    
    Ok(folder.id)
}

pub fn list_gdrive_books(token: &str, folder_id: &str) -> Result<Vec<GDriveFile>, String> {
    let client = Client::new();
    let query = format!("'{}' in parents and trashed = false and mimeType = 'application/pdf'", folder_id);

    let query_params = [
        ("q", query.as_str()),
        ("fields", "files(id, name, mimeType, size, properties)"),
        ("pageSize", "1000"),
    ];

    let res = client
        .get("https://www.googleapis.com/drive/v3/files")
        .bearer_auth(token)
        .query(&query_params)
        .send()
        .map_err(|e| e.to_string())?;

    if !res.status().is_success() {
        return Err(format!("GDrive list error: {}", res.text().unwrap_or_default()));
    }

    let list = res
        .json::<GDriveFileList>()
        .map_err(|e| e.to_string())?;

    Ok(list.files)
}

pub fn download_gdrive_file(token: &str, file_id: &str, dest_path: &Path) -> Result<(), String> {
    let client = Client::new();
    let url = format!("https://www.googleapis.com/drive/v3/files/{}?alt=media", file_id);

    let mut res = client
        .get(&url)
        .bearer_auth(token)
        .send()
        .map_err(|e| e.to_string())?;

    if !res.status().is_success() {
        return Err(format!("GDrive download error: {}", res.text().unwrap_or_default()));
    }

    let mut file = fs::File::create(dest_path).map_err(|e| e.to_string())?;
    res.copy_to(&mut file).map_err(|e| format!("Copy failed: {}", e))?;
    Ok(())
}

pub fn upload_local_file(
    token: &str,
    folder_id: &str,
    file_path: &Path,
    name: &str,
    progress: &str,
    last_read_ms: u64,
) -> Result<GDriveFile, String> {
    let client = Client::new();

    let mut props_map = HashMap::new();
    props_map.insert("progress".to_string(), progress.to_string());
    props_map.insert("last_read".to_string(), last_read_ms.to_string());

    #[derive(Serialize)]
    struct UploadMetadata<'a> {
        name: &'a str,
        parents: Vec<&'a str>,
        properties: HashMap<String, String>,
    }

    let metadata = UploadMetadata {
        name,
        parents: vec![folder_id],
        properties: props_map,
    };

    let metadata_json = serde_json::to_string(&metadata).map_err(|e| e.to_string())?;

    let form = multipart::Form::new()
        .part("metadata", multipart::Part::text(metadata_json).mime_str("application/json; charset=UTF-8").unwrap())
        .file("media", file_path).map_err(|e| e.to_string())?;

    let res = client
        .post("https://www.googleapis.com/upload/drive/v3/files?uploadType=multipart")
        .bearer_auth(token)
        .multipart(form)
        .send()
        .map_err(|e| e.to_string())?;

    if !res.status().is_success() {
        return Err(format!("GDrive upload error: {}", res.text().unwrap_or_default()));
    }

    let uploaded_file = res
        .json::<GDriveFile>()
        .map_err(|e| e.to_string())?;

    Ok(uploaded_file)
}

pub fn update_gdrive_properties(
    token: &str,
    file_id: &str,
    progress: &str,
    last_read_ms: u64,
) -> Result<(), String> {
    let client = Client::new();
    let url = format!("https://www.googleapis.com/drive/v3/files/{}", file_id);

    let mut props_map = HashMap::new();
    props_map.insert("progress".to_string(), progress.to_string());
    props_map.insert("last_read".to_string(), last_read_ms.to_string());

    let mut body = HashMap::new();
    body.insert("properties", props_map);

    let res = client
        .patch(&url)
        .bearer_auth(token)
        .json(&body)
        .send()
        .map_err(|e| e.to_string())?;

    if !res.status().is_success() {
        return Err(format!("GDrive patch properties error: {}", res.text().unwrap_or_default()));
    }

    Ok(())
}

pub fn delete_gdrive_file(token: &str, file_id: &str) -> Result<(), String> {
    let client = Client::new();
    let url = format!("https://www.googleapis.com/drive/v3/files/{}", file_id);
    let res = client
        .delete(&url)
        .bearer_auth(token)
        .send()
        .map_err(|e| e.to_string())?;
    
    if !res.status().is_success() && res.status() != 404 {
        return Err(format!("GDrive delete error: {}", res.text().unwrap_or_default()));
    }
    Ok(())
}

// -------------------------------------------------------------
// Library Synchronization Logic (Reconciliation)
// -------------------------------------------------------------

pub fn sync_library() -> Result<Vec<BookMetadata>, String> {
    let token = get_valid_token()?;
    let folder_id = get_or_create_flyreader_folder(&token)?;
    let remote_files = list_gdrive_books(&token, &folder_id)?;
    let mut db = load_library_db()?;

    let mut remote_ids = HashSet::new();

    // 1. Reconcile GDrive files
    for r_file in remote_files {
        remote_ids.insert(r_file.id.clone());

        let r_props = r_file.properties.unwrap_or_default();
        let r_progress = r_props.get("progress").cloned().unwrap_or_else(|| "page:1".to_string());
        let r_last_read = r_props.get("last_read")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);

        let r_size = r_file.size.and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);

        if let Some(l_book) = db.books.get_mut(&r_file.id) {
            // Book exists locally, compare timestamps
            if r_last_read > l_book.last_read {
                l_book.progress = r_progress;
                l_book.last_read = r_last_read;
            } else if l_book.last_read > r_last_read {
                // Local is newer, upload progress to GDrive
                let _ = update_gdrive_properties(&token, &r_file.id, &l_book.progress, l_book.last_read);
            }
        } else {
            // Book exists on GDrive but not in local metadata database
            let book = BookMetadata {
                id: r_file.id.clone(),
                name: r_file.name,
                mime_type: r_file.mime_type.clone().unwrap_or_else(|| "application/pdf".to_string()),
                size: r_size,
                cached_path: None,
                progress: r_progress,
                last_read: r_last_read,
            };
            db.books.insert(r_file.id.clone(), book);
        }
    }

    // 2. Upload local-only books
    let local_only_ids: Vec<String> = db.books.keys()
        .filter(|id| id.starts_with("local_"))
        .cloned()
        .collect();

    for l_id in local_only_ids {
        let l_book = db.books.remove(&l_id).unwrap();
        let cache_path_str = l_book.cached_path.clone().unwrap_or_default();
        let cache_path = PathBuf::from(&cache_path_str);

        if cache_path.exists() {
            match upload_local_file(&token, &folder_id, &cache_path, &l_book.name, &l_book.progress, l_book.last_read) {
                Ok(r_file) => {
                    let ext = cache_path.extension().and_then(|e| e.to_str()).unwrap_or("pdf");
                    let new_filename = format!("{}.{}", r_file.id, ext);
                    let mut new_cache_path = get_books_dir()?;
                    new_cache_path.push(&new_filename);

                    let _ = fs::rename(&cache_path, &new_cache_path);

                    let updated_book = BookMetadata {
                        id: r_file.id.clone(),
                        name: l_book.name,
                        mime_type: l_book.mime_type,
                        size: l_book.size,
                        cached_path: Some(new_cache_path.to_string_lossy().to_string()),
                        progress: l_book.progress,
                        last_read: l_book.last_read,
                    };
                    db.books.insert(r_file.id.clone(), updated_book);
                    remote_ids.insert(r_file.id);
                }
                Err(e) => {
                    // Put it back with local ID on failure so we retry later
                    db.books.insert(l_id, l_book);
                    log::error!("Failed to upload book during sync: {}", e);
                }
            }
        }
    }

    // 3. Remove local cache if deleted on Google Drive
    let to_delete: Vec<String> = db.books.keys()
        .filter(|id| !id.starts_with("local_") && !remote_ids.contains(*id))
        .cloned()
        .collect();

    for d_id in to_delete {
        if let Some(book) = db.books.remove(&d_id) {
            if let Some(cached_path_str) = book.cached_path {
                let path = PathBuf::from(cached_path_str);
                if path.exists() {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }

    save_library_db(&db)?;

    let mut books_list: Vec<BookMetadata> = db.books.values().cloned().collect();
    books_list.sort_by(|a, b| b.last_read.cmp(&a.last_read));
    Ok(books_list)
}

pub fn download_book_to_cache(book_id: &str) -> Result<String, String> {
    let token = get_valid_token()?;
    let books_dir = get_books_dir()?;
    let file_path = books_dir.join(format!("{}.pdf", book_id));
    
    download_gdrive_file(&token, book_id, &file_path)?;
    
    let path_str = file_path.to_string_lossy().to_string();
    let mut db = load_library_db()?;
    if let Some(book) = db.books.get_mut(book_id) {
        book.cached_path = Some(path_str.clone());
        let _ = save_library_db(&db);
    }
    
    Ok(path_str)
}
