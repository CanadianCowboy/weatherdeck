//! Small on-disk JSON cache so the app does not hammer the public APIs and can
//! still show the last good data when the network is down.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cached<T> {
    pub fetched_at: i64,
    pub value: T,
}

#[derive(Debug, Clone)]
pub struct Cache {
    dir: PathBuf,
}

impl Cache {
    pub fn new(dir: PathBuf) -> Self {
        Cache { dir }
    }

    pub fn default_dir() -> PathBuf {
        if let Ok(p) = std::env::var("WEATHER_TUI_CACHE") {
            return PathBuf::from(p);
        }
        dirs::cache_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("weather-tui")
    }

    pub fn dir(&self) -> &PathBuf {
        &self.dir
    }

    fn path_for(&self, key: &str) -> PathBuf {
        let safe: String = key
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' { c } else { '_' })
            .collect();
        self.dir.join(format!("{safe}.json"))
    }

    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<Cached<T>> {
        let text = std::fs::read_to_string(self.path_for(key)).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn put<T: Serialize>(&self, key: &str, fetched_at: i64, value: &T) {
        let _ = std::fs::create_dir_all(&self.dir);
        let entry = Cached { fetched_at, value };
        if let Ok(text) = serde_json::to_string(&entry) {
            let _ = std::fs::write(self.path_for(key), text);
        }
    }

    /// Fresh means: the entry exists and is younger than `ttl` seconds.
    pub fn is_fresh(fetched_at: i64, now: i64, ttl: i64) -> bool {
        now.saturating_sub(fetched_at) < ttl && fetched_at <= now + 60
    }
}

/// Fetch with cache: fresh cache returns immediately. Otherwise call `fetch`.
/// On fetch failure, fall back to stale cache (returned with `stale = true`).
pub async fn cached_fetch<T, F, Fut>(
    cache: &Cache,
    key: &str,
    ttl: i64,
    now: i64,
    fetch: F,
) -> Result<(T, bool), String>
where
    T: Serialize + DeserializeOwned + Clone,
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    let existing: Option<Cached<T>> = cache.get(key);
    if let Some(c) = &existing {
        if Cache::is_fresh(c.fetched_at, now, ttl) {
            return Ok((c.value.clone(), false));
        }
    }
    match fetch().await {
        Ok(value) => {
            cache.put(key, now, &value);
            Ok((value, false))
        }
        Err(e) => match existing {
            Some(c) => Ok((c.value, true)),
            None => Err(e),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn caches_and_serves_fresh_values() {
        let dir = std::env::temp_dir().join(format!("weather-tui-test-{}", std::process::id()));
        let cache = Cache::new(dir.clone());
        let key = "unit_test_key";
        let (v, stale) = cached_fetch(&cache, key, 600, 1000, || async { Ok(42u32) }).await.unwrap();
        assert_eq!((v, stale), (42, false));
        // Within TTL: fetch closure must not be needed.
        let (v, stale) = cached_fetch(&cache, key, 600, 1100, || async { Err("should not run".to_string()) })
            .await
            .unwrap();
        assert_eq!((v, stale), (42, false));
        // Past TTL with failing fetch: stale value is returned.
        let (v, stale) = cached_fetch(&cache, key, 600, 2000, || async { Err("offline".to_string()) })
            .await
            .unwrap();
        assert_eq!((v, stale), (42, true));
        let _ = std::fs::remove_dir_all(dir);
    }
}
