//! Daily-cached foreign-exchange rates for calculator currency conversions.
//!
//! Ported from `src-tauri/src/commands/rates.rs`. The cache file keeps the
//! reference `rates.json` shape (`base`, `date`, `rates`, `fetched_day`) and is
//! refreshed at most once per UTC calendar day. Network retrieval is
//! injectable ([`RatesFetcher`]) so the core cache logic is deterministic and
//! testable offline; an optional `http` feature supplies the reference
//! Frankfurter/allratestoday client.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::math::CurrencyRates;

/// File name inside the app data directory.
pub const RATES_FILE_NAME: &str = "rates.json";

/// Rate endpoints, tried in order. Both answer with the Frankfurter `/latest`
/// shape from the same ECB table; the second is only asked when the first
/// fails.
pub const RATE_URLS: [&str; 2] = [
    "https://api.frankfurter.app/latest?from=USD",
    "https://allratestoday.com/api/compat/frankfurter/latest?from=USD",
];

/// Reference per-request timeout in seconds.
pub const FETCH_TIMEOUT_SECONDS: u64 = 8;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rates {
    /// Base currency the rates are quoted against (always "USD" here).
    pub base: String,
    /// Reference date of the rates as reported upstream (YYYY-MM-DD).
    pub date: String,
    /// Currency code -> units of that currency per 1 unit of `base`. Includes
    /// the base itself at 1.0 so every code resolves with the same lookup.
    pub rates: HashMap<String, f64>,
    /// Days since the Unix epoch when we last fetched, used to throttle to one
    /// network refresh per day.
    #[serde(default)]
    pub fetched_day: u64,
}

impl Rates {
    /// Calculator-facing view (drops the cache-only `fetched_day` field).
    pub fn currency_rates(&self) -> CurrencyRates {
        CurrencyRates {
            base: self.base.clone(),
            date: self.date.clone(),
            rates: self.rates.clone(),
        }
    }
}

/// Shape of the Frankfurter `/latest` response.
#[derive(Debug, Deserialize)]
struct FrankfurterResponse {
    base: String,
    date: String,
    rates: HashMap<String, f64>,
}

/// Parse a Frankfurter `/latest` JSON body, adding the base currency at 1.0
/// when upstream omits it.
pub fn parse_frankfurter_response(body: &str) -> Result<Rates, String> {
    let response: FrankfurterResponse =
        serde_json::from_str(body).map_err(|error| format!("parse rates response: {error}"))?;
    let mut rates = response.rates;
    rates.entry(response.base.clone()).or_insert(1.0);
    Ok(Rates {
        base: response.base,
        date: response.date,
        rates,
        fetched_day: 0,
    })
}

/// Days since the Unix epoch for throttling; matches the reference
/// `SystemTime::now().duration_since(UNIX_EPOCH).as_secs() / 86_400`.
pub fn today_day_from_system() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() / 86_400)
        .unwrap_or(0)
}

pub fn today_day_from_unix_seconds(seconds: u64) -> u64 {
    seconds / 86_400
}

pub fn read_rates_cache(path: &Path) -> Option<Rates> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Replace a persistent file atomically so an interrupted write cannot leave
/// valid data truncated or partially rewritten.
pub fn atomic_write(path: &Path, contents: impl AsRef<[u8]>) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;

    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    temp.write_all(contents.as_ref())
        .map_err(|error| error.to_string())?;
    temp.flush().map_err(|error| error.to_string())?;
    temp.as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    temp.persist(path)
        .map_err(|error| error.error.to_string())?;

    #[cfg(unix)]
    fs::File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| error.to_string())?;

    Ok(())
}

/// Injectable network client for [`RatesService`].
pub trait RatesFetcher {
    fn fetch_rates(&self) -> Result<Rates, String>;
}

impl<F> RatesFetcher for F
where
    F: Fn() -> Result<Rates, String>,
{
    fn fetch_rates(&self) -> Result<Rates, String> {
        self()
    }
}

/// Cache-backed rates service. Takes an explicit cache path (no Tauri handle)
/// and an explicit day or clock for deterministic tests.
#[derive(Debug, Clone)]
pub struct RatesService {
    cache_path: PathBuf,
}

impl RatesService {
    pub fn new(cache_path: impl Into<PathBuf>) -> Self {
        Self {
            cache_path: cache_path.into(),
        }
    }

    /// `<app-data>/rates.json`, matching the reference cache location.
    pub fn for_data_dir(data_dir: impl AsRef<Path>) -> Self {
        Self::new(data_dir.as_ref().join(RATES_FILE_NAME))
    }

    pub fn cache_path(&self) -> &Path {
        &self.cache_path
    }

    /// Return today's FX rates, refreshing at most once per day and falling
    /// back to the last good cache when the fetch fails. Errors only when
    /// there is neither a fresh fetch nor any cache to serve.
    pub fn get_rates<F>(&self, today_day: u64, fetch: F) -> Result<Rates, String>
    where
        F: FnOnce() -> Result<Rates, String>,
    {
        let parent = self
            .cache_path
            .parent()
            .ok_or_else(|| format!("{} has no parent directory", self.cache_path.display()))?;
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;

        if let Some(cache) = read_rates_cache(&self.cache_path)
            && cache.fetched_day == today_day
        {
            return Ok(cache);
        }

        match fetch() {
            Ok(mut fresh) => {
                fresh.fetched_day = today_day;
                if let Ok(json) = serde_json::to_string(&fresh) {
                    let _ = atomic_write(&self.cache_path, json);
                }
                Ok(fresh)
            }
            Err(error) => read_rates_cache(&self.cache_path).ok_or(error),
        }
    }

    pub fn get_rates_with_fetcher<F: RatesFetcher + ?Sized>(
        &self,
        today_day: u64,
        fetcher: &F,
    ) -> Result<Rates, String> {
        self.get_rates(today_day, || fetcher.fetch_rates())
    }

    pub fn get_rates_current_day<F>(&self, fetch: F) -> Result<Rates, String>
    where
        F: FnOnce() -> Result<Rates, String>,
    {
        self.get_rates(today_day_from_system(), fetch)
    }
}

/// Optional blocking HTTP fetcher matching the reference request sequence,
/// timeout and error strings. Disabled by default (`http` feature).
#[cfg(feature = "http")]
pub mod http {
    use std::time::Duration;

    use super::{FETCH_TIMEOUT_SECONDS, RATE_URLS, Rates, parse_frankfurter_response};

    #[derive(Debug, Default, Clone, Copy)]
    pub struct HttpRatesFetcher;

    impl super::RatesFetcher for HttpRatesFetcher {
        fn fetch_rates(&self) -> Result<Rates, String> {
            let mut last_error = String::new();
            for url in RATE_URLS {
                match fetch_rates_from(url) {
                    Ok(rates) => return Ok(rates),
                    Err(error) => last_error = error,
                }
            }
            Err(last_error)
        }
    }

    pub fn fetch_rates_from(url: &str) -> Result<Rates, String> {
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(FETCH_TIMEOUT_SECONDS))
            .build()
            .map_err(|error| format!("rates request failed: {error}"))?;
        let response = client
            .get(url)
            .send()
            .map_err(|error| format!("rates request failed: {error}"))?;
        if !response.status().is_success() {
            return Err(format!("rates endpoint returned {}", response.status()));
        }
        let body = response
            .text()
            .map_err(|error| format!("parse rates response: {error}"))?;
        parse_frankfurter_response(&body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::CurrencyRates;

    fn sample_rates(date: &str, fetched_day: u64) -> Rates {
        let mut rates = HashMap::new();
        rates.insert("USD".to_owned(), 1.0);
        rates.insert("EUR".to_owned(), 0.9);
        Rates {
            base: "USD".to_owned(),
            date: date.to_owned(),
            rates,
            fetched_day,
        }
    }

    #[test]
    fn parse_frankfurter_normalizes_base_entry() {
        let parsed = parse_frankfurter_response(
            r#"{"base":"USD","date":"2026-08-07","rates":{"EUR":0.92,"GBP":0.79}}"#,
        )
        .unwrap();
        assert_eq!(parsed.base, "USD");
        assert_eq!(parsed.date, "2026-08-07");
        assert_eq!(parsed.rates["USD"], 1.0);
        assert_eq!(parsed.rates["EUR"], 0.92);
        assert_eq!(parsed.fetched_day, 0);
        // Explicit base entry is preserved.
        let explicit = parse_frankfurter_response(
            r#"{"base":"USD","date":"2026-08-07","rates":{"USD":1.1,"EUR":0.92}}"#,
        )
        .unwrap();
        assert_eq!(explicit.rates["USD"], 1.1);
        assert!(parse_frankfurter_response("not json").is_err());
    }

    #[test]
    fn rates_json_shape_and_legacy_missing_fetched_day() {
        let serialized = serde_json::to_value(sample_rates("2026-08-07", 123)).unwrap();
        assert_eq!(serialized["base"], "USD");
        assert_eq!(serialized["date"], "2026-08-07");
        assert_eq!(serialized["rates"]["EUR"], 0.9);
        assert_eq!(serialized["fetched_day"], 123);

        let legacy: Rates =
            serde_json::from_str(r#"{"base":"USD","date":"2026-08-07","rates":{"USD":1}}"#)
                .unwrap();
        assert_eq!(legacy.fetched_day, 0);
    }

    #[test]
    fn fresh_cache_is_returned_without_fetching() {
        let dir = tempfile::tempdir().unwrap();
        let service = RatesService::for_data_dir(dir.path());
        let cached = sample_rates("2026-08-07", 100);
        fs::write(
            service.cache_path(),
            serde_json::to_string(&cached).unwrap(),
        )
        .unwrap();

        let result = service
            .get_rates(100, || panic!("fresh cache must not fetch"))
            .unwrap();
        assert_eq!(result, cached);
    }

    #[test]
    fn stale_cache_refreshes_and_is_written_back() {
        let dir = tempfile::tempdir().unwrap();
        let service = RatesService::for_data_dir(dir.path());
        fs::write(
            service.cache_path(),
            serde_json::to_string(&sample_rates("2026-08-06", 99)).unwrap(),
        )
        .unwrap();

        let fetched = parse_frankfurter_response(
            r#"{"base":"USD","date":"2026-08-07","rates":{"EUR":0.92}}"#,
        )
        .unwrap();
        let result = service.get_rates(100, || Ok(fetched.clone())).unwrap();
        assert_eq!(result.fetched_day, 100);
        assert_eq!(result.date, "2026-08-07");
        assert_eq!(result.rates["USD"], 1.0);

        let stored = read_rates_cache(service.cache_path()).unwrap();
        assert_eq!(stored, result);
        assert_eq!(stored.rates["EUR"], 0.92);
    }

    #[test]
    fn stale_cache_is_served_when_fetch_fails() {
        let dir = tempfile::tempdir().unwrap();
        let service = RatesService::for_data_dir(dir.path());
        let stale = sample_rates("2026-08-06", 99);
        let raw = serde_json::to_string(&stale).unwrap();
        fs::write(service.cache_path(), &raw).unwrap();

        let result = service
            .get_rates(100, || Err("offline".to_owned()))
            .unwrap();
        assert_eq!(result, stale);
        assert_eq!(fs::read_to_string(service.cache_path()).unwrap(), raw);
    }

    #[test]
    fn missing_and_corrupt_cache_propagate_fetch_error() {
        let dir = tempfile::tempdir().unwrap();
        let service = RatesService::for_data_dir(dir.path());
        let error = service
            .get_rates(100, || Err("offline".to_owned()))
            .unwrap_err();
        assert_eq!(error, "offline");

        fs::write(service.cache_path(), "{broken").unwrap();
        let error = service
            .get_rates(100, || Err("still offline".to_owned()))
            .unwrap_err();
        assert_eq!(error, "still offline");
    }

    #[test]
    fn fetched_rates_are_written_even_when_cache_was_stale_and_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let service = RatesService::for_data_dir(dir.path());
        fs::write(service.cache_path(), "{broken").unwrap();
        let fresh = sample_rates("2026-08-07", 0);
        let result = service.get_rates(100, || Ok(fresh)).unwrap();
        assert_eq!(result.fetched_day, 100);
        assert!(read_rates_cache(service.cache_path()).is_some());
    }

    #[test]
    fn fetcher_trait_and_currency_view() {
        let dir = tempfile::tempdir().unwrap();
        let service = RatesService::for_data_dir(dir.path());
        let fetcher = || Ok(sample_rates("2026-08-07", 0));
        let rates = service.get_rates_with_fetcher(100, &fetcher).unwrap();
        let view: CurrencyRates = rates.currency_rates();
        assert_eq!(view.base, "USD");
        assert_eq!(view.date, "2026-08-07");
        assert_eq!(view.rates["EUR"], 0.9);
        assert_eq!(RATE_URLS[0], "https://api.frankfurter.app/latest?from=USD");
        assert_eq!(
            RATE_URLS[1],
            "https://allratestoday.com/api/compat/frankfurter/latest?from=USD"
        );
        assert_eq!(today_day_from_unix_seconds(86_400 * 42 + 5), 42);
    }

    #[test]
    fn atomic_write_creates_and_replaces_without_truncating_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rates.json");
        atomic_write(&path, b"first").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"first");
        atomic_write(&path, b"second").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"second");

        let impossible = path.join("child.json");
        assert!(atomic_write(&impossible, b"invalid").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"second");
    }
}
