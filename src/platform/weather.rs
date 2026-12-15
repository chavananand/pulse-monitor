//! Current weather from Open-Meteo (free, no account or key), fetched over HTTPS with
//! Windows' own WinHTTP stack.
//!
//! Privacy: the only data ever sent is the city name typed by the user (once, to look up
//! its coordinates) and then those coordinates every 30 minutes. Nothing about the user
//! or the PC is sent; the user agent is generic.

use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Networking::WinHttp::{
    INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows::core::{HSTRING, PCWSTR, w};

/// How often the forecast is refreshed.
const REFRESH: Duration = Duration::from_secs(30 * 60);
/// Retry delay after a failed fetch (offline, service down).
const RETRY: Duration = Duration::from_secs(5 * 60);
/// Readings older than this are hidden rather than shown as current.
pub const MAX_AGE: Duration = Duration::from_secs(3 * 60 * 60);
/// Cap on response size; real responses are a few hundred bytes.
const MAX_RESPONSE: usize = 64 * 1024;

/// A place found by name.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    /// "Pune, Maharashtra, India".
    pub label: String,
    pub latitude: f64,
    pub longitude: f64,
}

/// Current conditions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    pub temperature_c: f32,
    /// WMO weather interpretation code.
    pub code: u8,
    pub fetched: Instant,
}

/// Plain-language description of a WMO weather code.
pub fn condition_text(code: u8) -> &'static str {
    match code {
        0 => "Clear",
        1 => "Mostly clear",
        2 => "Partly cloudy",
        3 => "Cloudy",
        45 | 48 => "Fog",
        51..=57 => "Drizzle",
        61..=67 => "Rain",
        71..=77 => "Snow",
        80..=82 => "Showers",
        85 | 86 => "Snow showers",
        95..=99 => "Thunderstorm",
        _ => "",
    }
}

/// Looks up a city by name. `Ok(None)` when nothing matches.
pub fn find_place(city: &str) -> Result<Option<Place>, String> {
    let path = format!(
        "/v1/search?count=1&language=en&format=json&name={}",
        percent_encode(city.trim())
    );
    let body = https_get("geocoding-api.open-meteo.com", &path)?;
    parse_place(&body)
}

fn parse_place(body: &str) -> Result<Option<Place>, String> {
    let json: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("Unexpected reply: {e}"))?;
    let Some(first) = json.get("results").and_then(|r| r.get(0)) else {
        return Ok(None);
    };
    let text = |key: &str| {
        first
            .get(key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
    };
    let (Some(latitude), Some(longitude)) = (
        first.get("latitude").and_then(|v| v.as_f64()),
        first.get("longitude").and_then(|v| v.as_f64()),
    ) else {
        return Ok(None);
    };
    let label = [text("name"), text("admin1"), text("country")]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ");
    Ok(Some(Place {
        label,
        latitude,
        longitude,
    }))
}

/// Current temperature (°C) and weather code at a location.
pub fn fetch_current(latitude: f64, longitude: f64) -> Result<Reading, String> {
    let path = format!(
        "/v1/forecast?latitude={latitude:.4}&longitude={longitude:.4}&current=temperature_2m,weather_code"
    );
    let body = https_get("api.open-meteo.com", &path)?;
    parse_current(&body)
}

fn parse_current(body: &str) -> Result<Reading, String> {
    let json: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("Unexpected reply: {e}"))?;
    let current = json.get("current").ok_or("No current weather in reply")?;
    let temperature_c = current
        .get("temperature_2m")
        .and_then(|v| v.as_f64())
        .ok_or("No temperature in reply")? as f32;
    let code = current
        .get("weather_code")
        .and_then(|v| v.as_u64())
        .unwrap_or(255)
        .min(255) as u8;
    Ok(Reading {
        temperature_c,
        code,
        fetched: Instant::now(),
    })
}

/// Percent-encodes a query value (UTF-8), keeping unreserved characters.
fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len() * 3);
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Owns a WinHTTP handle and closes it on drop.
struct Handle(*mut core::ffi::c_void);

impl Handle {
    fn new(raw: *mut core::ffi::c_void, what: &str) -> Result<Self, String> {
        if raw.is_null() {
            Err(format!(
                "{what} failed: {}",
                windows::core::Error::from_thread()
            ))
        } else {
            Ok(Self(raw))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

/// Blocking HTTPS GET with short timeouts; returns the body as text.
fn https_get(host: &str, path: &str) -> Result<String, String> {
    unsafe {
        let session = Handle::new(
            WinHttpOpen(
                w!("PulseMonitor"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ),
            "Opening HTTP session",
        )?;
        WinHttpSetTimeouts(session.0, 5_000, 5_000, 5_000, 10_000)
            .map_err(|e| format!("Setting timeouts failed: {e}"))?;
        let connection = Handle::new(
            WinHttpConnect(
                session.0,
                &HSTRING::from(host),
                INTERNET_DEFAULT_HTTPS_PORT,
                0,
            ),
            "Connecting",
        )?;
        let request = Handle::new(
            WinHttpOpenRequest(
                connection.0,
                w!("GET"),
                &HSTRING::from(path),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            ),
            "Opening request",
        )?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)
            .map_err(|e| format!("Sending request failed: {e}"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|e| format!("No response: {e}"))?;

        let mut body = Vec::new();
        loop {
            let mut available = 0u32;
            WinHttpQueryDataAvailable(request.0, &mut available)
                .map_err(|e| format!("Reading response failed: {e}"))?;
            if available == 0 {
                break;
            }
            let start = body.len();
            body.resize(start + available as usize, 0);
            let mut read = 0u32;
            WinHttpReadData(
                request.0,
                body[start..].as_mut_ptr().cast(),
                available,
                &mut read,
            )
            .map_err(|e| format!("Reading response failed: {e}"))?;
            body.truncate(start + read as usize);
            if body.len() > MAX_RESPONSE {
                return Err("Response too large".into());
            }
        }
        String::from_utf8(body).map_err(|_| "Response is not text".into())
    }
}

#[derive(Default)]
struct Control {
    location: Option<(f64, f64)>,
    changed: bool,
    stop: bool,
}

/// Background thread that keeps the current reading fresh and notifies the widget.
pub struct WeatherService {
    reading: Arc<Mutex<Option<Reading>>>,
    control: Arc<(Mutex<Control>, Condvar)>,
    handle: Option<JoinHandle<()>>,
}

impl WeatherService {
    /// Starts the service; `on_update` runs on the worker thread after each new reading.
    pub fn spawn<F: Fn() + Send + 'static>(location: Option<(f64, f64)>, on_update: F) -> Self {
        let reading = Arc::new(Mutex::new(None));
        let control = Arc::new((
            Mutex::new(Control {
                location,
                changed: true,
                stop: false,
            }),
            Condvar::new(),
        ));
        let worker_reading = Arc::clone(&reading);
        let worker_control = Arc::clone(&control);
        let handle = thread::Builder::new()
            .name("pulse-weather".into())
            .spawn(move || run(worker_reading, worker_control, on_update))
            .ok();
        Self {
            reading,
            control,
            handle,
        }
    }

    /// Latest reading, unless it is too old to show.
    pub fn current(&self) -> Option<Reading> {
        let reading = *self.reading.lock().ok()?;
        reading.filter(|r| r.fetched.elapsed() < MAX_AGE)
    }

    /// Switches location (or turns weather off with `None`) and fetches at once.
    pub fn set_location(&self, location: Option<(f64, f64)>) {
        if let Ok(mut r) = self.reading.lock() {
            *r = None;
        }
        let (lock, cvar) = &*self.control;
        if let Ok(mut c) = lock.lock() {
            c.location = location;
            c.changed = true;
            cvar.notify_all();
        }
    }
}

impl Drop for WeatherService {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.control;
        if let Ok(mut c) = lock.lock() {
            c.stop = true;
            cvar.notify_all();
        }
        // The worker may be inside a request (timeouts cap it at ~25 s); don't block exit.
        drop(self.handle.take());
    }
}

fn run<F: Fn()>(
    reading: Arc<Mutex<Option<Reading>>>,
    control: Arc<(Mutex<Control>, Condvar)>,
    on_update: F,
) {
    let (lock, cvar) = &*control;
    let mut wait = Duration::ZERO;
    loop {
        // Sleep until it's time to fetch, the location changes, or we're stopped.
        let location = {
            let Ok(mut c) = lock.lock() else { return };
            let deadline = Instant::now() + wait;
            while !c.stop && !c.changed && (c.location.is_none() || Instant::now() < deadline) {
                let timeout = if c.location.is_none() {
                    Duration::from_secs(3600)
                } else {
                    deadline.saturating_duration_since(Instant::now())
                };
                let Ok((next, _)) = cvar.wait_timeout(c, timeout) else {
                    return;
                };
                c = next;
            }
            if c.stop {
                return;
            }
            c.changed = false;
            c.location
        };
        let Some((lat, lon)) = location else {
            wait = REFRESH;
            continue;
        };
        wait = match fetch_current(lat, lon) {
            Ok(r) => {
                if let Ok(mut slot) = reading.lock() {
                    *slot = Some(r);
                }
                on_update();
                REFRESH
            }
            Err(_) => RETRY,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_geocoding_reply() {
        let body = r#"{"results":[{"id":1259229,"name":"Pune","latitude":18.51957,"longitude":73.85535,
            "country":"India","admin1":"Maharashtra"}],"generationtime_ms":0.5}"#;
        let place = parse_place(body).unwrap().unwrap();
        assert_eq!(place.label, "Pune, Maharashtra, India");
        assert!((place.latitude - 18.51957).abs() < 1e-9);
        assert_eq!(parse_place(r#"{"generationtime_ms":0.2}"#).unwrap(), None);
    }

    #[test]
    fn parses_current_weather_reply() {
        let body = r#"{"latitude":18.5,"longitude":73.875,"current_units":{"temperature_2m":"°C"},
            "current":{"time":"2026-12-15T21:45","interval":900,"temperature_2m":18.3,"weather_code":2}}"#;
        let r = parse_current(body).unwrap();
        assert!((r.temperature_c - 18.3).abs() < 1e-4);
        assert_eq!(r.code, 2);
        assert!(parse_current(r#"{"error":true,"reason":"bad"}"#).is_err());
    }

    #[test]
    fn describes_weather_codes() {
        assert_eq!(condition_text(0), "Clear");
        assert_eq!(condition_text(2), "Partly cloudy");
        assert_eq!(condition_text(63), "Rain");
        assert_eq!(condition_text(96), "Thunderstorm");
        assert_eq!(condition_text(200), "");
    }

    #[test]
    fn percent_encodes_city_names() {
        assert_eq!(percent_encode("New York"), "New%20York");
        assert_eq!(percent_encode("São Paulo"), "S%C3%A3o%20Paulo");
        assert_eq!(percent_encode("a&b=c"), "a%26b%3Dc");
    }

    /// Real network round trip, run manually:
    /// `cargo test live_open_meteo -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_open_meteo_round_trip() {
        let place = find_place("London")
            .expect("lookup works")
            .expect("London exists");
        println!(
            "place: {} ({:.3}, {:.3})",
            place.label, place.latitude, place.longitude
        );
        let reading = fetch_current(place.latitude, place.longitude).expect("forecast works");
        println!(
            "now: {:.1} °C, code {} ({})",
            reading.temperature_c,
            reading.code,
            condition_text(reading.code)
        );
        assert!((-60.0..60.0).contains(&reading.temperature_c));
    }
}
