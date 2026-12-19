use crate::{utc_timestamp, Result};
use serde_json::{Map, Value};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

const MAX_LOG_BYTES: u64 = 256 * 1024;
static CONFIG_LOCK: Mutex<()> = Mutex::new(());
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn read_config_locked(path: &Path) -> Result<Map<String, Value>> {
    let raw = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(e) => return Err(e.into()),
    };
    if raw.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(&raw)? {
        Value::Object(map) => Ok(map),
        _ => Err(format!("Config file {} must contain a JSON object", path.display()).into()),
    }
}

pub fn read_config(path: &Path) -> Map<String, Value> {
    let _guard = CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_config_locked(path).unwrap_or_default()
}

pub fn update_config_if_changed<F>(path: &Path, mutator: F) -> Result<Map<String, Value>>
where
    F: FnOnce(&mut Map<String, Value>) -> bool,
{
    let _guard = CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut cfg = read_config_locked(path)?;
    if mutator(&mut cfg) {
        let json = serde_json::to_string_pretty(&Value::Object(cfg.clone()))?;
        atomic_write(path, json.as_bytes())?;
    }
    Ok(cfg)
}

pub fn update_config<F>(path: &Path, mutator: F) -> Result<Map<String, Value>>
where
    F: FnOnce(&mut Map<String, Value>),
{
    update_config_if_changed(path, |cfg| {
        mutator(cfg);
        true
    })
}

pub fn save_config_merge(path: &Path, incoming: &Map<String, Value>) -> Result<Map<String, Value>> {
    update_config(path, |merged| {
        for (k, v) in incoming {
            merged.insert(k.clone(), v.clone());
        }
    })
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    let pid = std::process::id();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".{file_name}.{pid}.{seq}.tmp");
    let tmp_path = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
        _ => std::path::PathBuf::from(tmp_name),
    };

    if let Err(e) = fs::write(&tmp_path, bytes) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e.into());
    }
    if fs::rename(&tmp_path, path).is_err() {
        let res = fs::write(path, bytes);
        let _ = fs::remove_file(&tmp_path);
        res?;
    }
    Ok(())
}

pub fn append_log(log_file: &Path, msg: &str, echo_stdout: bool) {
    let line = format!("[{}] {}\n", utc_timestamp(), msg);
    if let Ok(meta) = fs::metadata(log_file) {
        if meta.len() > MAX_LOG_BYTES {
            let _ = fs::write(log_file, b"");
        }
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log_file) {
        let _ = f.write_all(line.as_bytes());
    }
    if echo_stdout {
        let _ = std::io::stdout().write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn atomic_write_and_merge_config() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("agy_cfg_test_{stamp}"));
        let cfg_path = dir.join("theme_config.json");

        let mut init = Map::new();
        init.insert("themeName".into(), json!("Furina Live"));
        init.insert("dimming".into(), json!(37));
        save_config_merge(&cfg_path, &init).unwrap();

        let mut patch = Map::new();
        patch.insert("dimming".into(), json!(45));
        patch.insert("wpMode".into(), json!("video"));
        let merged = save_config_merge(&cfg_path, &patch).unwrap();

        assert_eq!(merged.get("themeName"), Some(&json!("Furina Live")));
        assert_eq!(merged.get("dimming"), Some(&json!(45)));
        assert_eq!(merged.get("wpMode"), Some(&json!("video")));
        assert!(!cfg_path.with_extension("json.tmp").exists());

        let log_path = dir.join("daemon.log");
        append_log(&log_path, "line1", false);
        assert!(fs::read_to_string(&log_path).unwrap().contains("line1"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_update_and_merge_no_lost_updates() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("agy_cfg_concurrent_{stamp}"));
        let cfg_path = dir.join("theme_config.json");

        let mut handles = Vec::new();
        for tid in 0..8usize {
            let p = cfg_path.clone();
            handles.push(std::thread::spawn(move || {
                for iter in 0..5usize {
                    let key = format!("k_{tid}_{iter}");
                    let val = json!(tid * 100 + iter);
                    if tid % 2 == 0 {
                        let mut patch = Map::new();
                        patch.insert(key, val);
                        save_config_merge(&p, &patch).unwrap();
                    } else {
                        update_config(&p, |cfg| {
                            cfg.insert(key, val);
                        })
                        .unwrap();
                    }
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        let final_cfg = read_config(&cfg_path);
        assert_eq!(final_cfg.len(), 40);
        for tid in 0..8usize {
            for iter in 0..5usize {
                let key = format!("k_{tid}_{iter}");
                assert_eq!(final_cfg.get(&key), Some(&json!(tid * 100 + iter)));
            }
        }
        let leftover_tmps = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftover_tmps, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_config_merge_does_not_wipe_corrupt_file() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("agy_cfg_corrupt_{stamp}"));
        fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("theme_config.json");
        fs::write(&cfg_path, "{invalid json").unwrap();

        let mut patch = Map::new();
        patch.insert("dimming".into(), json!(50));
        let res = save_config_merge(&cfg_path, &patch);
        assert!(res.is_err(), "save_config_merge must error on corrupt JSON");
        assert_eq!(fs::read_to_string(&cfg_path).unwrap(), "{invalid json");

        let _ = fs::remove_dir_all(&dir);
    }
}
