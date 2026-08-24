use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Credentials {
    pub client_id: String,
    pub client_secret: String,
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: u64, // unix timestamp in seconds
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct BookMetadata {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub size: u64,
    pub cached_path: Option<String>,
    pub progress: String, // e.g. "page:1"
    pub last_read: u64,   // unix timestamp in ms
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct LibraryDatabase {
    pub books: HashMap<String, BookMetadata>,
}

pub fn get_app_config_dir() -> Result<PathBuf, String> {
    let mut path = dirs::config_dir()
        .ok_or_else(|| "Could not locate config directory".to_string())?;
    path.push("flyreader");
    fs::create_dir_all(&path).map_err(|e| format!("Failed to create config dir: {}", e))?;
    Ok(path)
}

pub fn get_app_data_dir() -> Result<PathBuf, String> {
    let mut path = dirs::data_dir()
        .ok_or_else(|| "Could not locate app data directory".to_string())?;
    path.push("flyreader");
    fs::create_dir_all(&path).map_err(|e| format!("Failed to create app data dir: {}", e))?;
    Ok(path)
}

pub fn get_books_dir() -> Result<PathBuf, String> {
    let mut path = get_app_data_dir()?;
    path.push("books");
    fs::create_dir_all(&path).map_err(|e| format!("Failed to create books cache directory: {}", e))?;
    Ok(path)
}

pub fn get_credentials_path() -> Result<PathBuf, String> {
    let mut path = get_app_config_dir()?;
    path.push("credentials.json");
    Ok(path)
}

pub fn get_library_db_path() -> Result<PathBuf, String> {
    let mut path = get_app_data_dir()?;
    path.push("library.json");
    Ok(path)
}

pub fn load_credentials() -> Result<Option<Credentials>, String> {
    let path = get_credentials_path()?;
    if !path.exists() {
        return Ok(None);
    }
    let content = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let creds = serde_json::from_str(&content).map_err(|e| e.to_string())?;
    Ok(Some(creds))
}

pub fn save_credentials(creds: &Credentials) -> Result<(), String> {
    let path = get_credentials_path()?;
    let content = serde_json::to_string_pretty(creds).map_err(|e| e.to_string())?;
    fs::write(path, content).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn clear_credentials() -> Result<(), String> {
    let path = get_credentials_path()?;
    if path.exists() {
        fs::remove_file(path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn load_library_db() -> Result<LibraryDatabase, String> {
    let path = get_library_db_path()?;
    if !path.exists() {
        return Ok(LibraryDatabase::default());
    }
    let content = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let db = serde_json::from_str(&content).map_err(|e| e.to_string())?;
    Ok(db)
}

pub fn save_library_db(db: &LibraryDatabase) -> Result<(), String> {
    let path = get_library_db_path()?;
    let content = serde_json::to_string_pretty(db).map_err(|e| e.to_string())?;
    fs::write(path, content).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn import_local_file(source_path: &Path, name: &str) -> Result<BookMetadata, String> {
    if !source_path.exists() {
        return Err("Source file does not exist".to_string());
    }

    let size = fs::metadata(source_path)
        .map_err(|e| format!("Failed to read metadata: {}", e))?
        .len();

    let ext = source_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("pdf");

    let temp_id = format!("local_{}", current_time_ms());
    let cache_filename = format!("{}.{}", temp_id, ext);

    let mut cache_path = get_books_dir()?;
    cache_path.push(cache_filename);

    fs::copy(source_path, &cache_path).map_err(|e| format!("Failed to copy file: {}", e))?;

    let book = BookMetadata {
        id: temp_id.clone(),
        name: name.to_string(),
        mime_type: "application/pdf".to_string(),
        size,
        cached_path: Some(cache_path.to_string_lossy().to_string()),
        progress: "page:1".to_string(),
        last_read: current_time_ms(),
    };

    let mut db = load_library_db()?;
    db.books.insert(temp_id, book.clone());
    save_library_db(&db)?;

    Ok(book)
}

pub fn current_time_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn current_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn parse_progress_page(progress: &str) -> u32 {
    if let Some(page_str) = progress.strip_prefix("page:") {
        page_str.parse::<u32>().unwrap_or(1)
    } else {
        progress.parse::<u32>().unwrap_or(1)
    }
}

pub fn format_file_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;

    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.0} KB", bytes as f64 / KB as f64)
    } else {
        format!("{} B", bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_progress_page() {
        assert_eq!(parse_progress_page("page:1"), 1);
        assert_eq!(parse_progress_page("page:42"), 42);
        assert_eq!(parse_progress_page("10"), 10);
        assert_eq!(parse_progress_page("invalid"), 1);
    }

    #[test]
    fn test_format_file_size() {
        assert_eq!(format_file_size(500), "500 B");
        assert_eq!(format_file_size(2048), "2 KB");
        assert_eq!(format_file_size(10 * 1024 * 1024), "10.0 MB");
        assert_eq!(format_file_size(2 * 1024 * 1024 * 1024), "2.0 GB");
    }

    #[test]
    fn test_library_db_serialization() {
        let mut db = LibraryDatabase::default();
        let book = BookMetadata {
            id: "test_123".to_string(),
            name: "Rust Programming.pdf".to_string(),
            mime_type: "application/pdf".to_string(),
            size: 1048576,
            cached_path: Some("/tmp/test_123.pdf".to_string()),
            progress: "page:15".to_string(),
            last_read: 1700000000000,
        };
        db.books.insert("test_123".to_string(), book);

        let json = serde_json::to_string(&db).expect("Serialization failed");
        let deserialized: LibraryDatabase = serde_json::from_str(&json).expect("Deserialization failed");
        assert_eq!(deserialized.books.len(), 1);
        let b = deserialized.books.get("test_123").unwrap();
        assert_eq!(b.name, "Rust Programming.pdf");
        assert_eq!(b.progress, "page:15");
    }
}
