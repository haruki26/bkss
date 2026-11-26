use std::{
    error::Error,
    fmt,
    io::{Read, Write},
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};

use bkss_core::{Source, SourceDescriptor, SourcePublisher, ThreadPublisher};
use bkss_integration::{
    Secret,
    base::{Cancellation, WorkerGuard, spawn_worker},
};
use gpui::App;
use serde::Deserialize;

use crate::settings::{self, Settings};

const UPDATE_INTERVAL: Duration = Duration::from_secs(60 * 60);

#[derive(Clone, Debug, PartialEq)]
pub struct WeatherState {
    pub condition: WeatherCondition,
    pub temperature: String,
    pub status: WeatherStatus,
    pub location: Option<WeatherLocation>,
    pub details: Option<WeatherDetails>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WeatherDetails {
    pub description: Option<String>,
    pub feels_like_c: Option<f64>,
    pub humidity_percent: Option<u32>,
    pub wind_speed_mps: Option<f64>,
    pub pressure_hpa: Option<u32>,
    pub prefecture: Option<String>,
    pub city: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WeatherLocation {
    pub latitude: f64,
    pub longitude: f64,
    pub source: WeatherLocationSource,
    pub accuracy_m: Option<f64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WeatherLocationSource {
    GeoClue,
    Ip,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WeatherCondition {
    ClearDay,
    ClearNight,
    CloudyDay,
    CloudyNight,
    ShowerRain,
    RainDay,
    RainNight,
    Thunder,
    Snow,
    Fog,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WeatherStatus {
    Loading,
    Ready,
    NotConfigured,
    Error,
}

impl Default for WeatherState {
    fn default() -> Self {
        Self {
            condition: WeatherCondition::Unknown,
            temperature: "--".into(),
            status: WeatherStatus::Loading,
            location: None,
            details: None,
        }
    }
}

#[derive(Debug)]
pub struct WeatherError(&'static str);

impl fmt::Display for WeatherError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl Error for WeatherError {}

pub struct WeatherSource {
    key: Option<Secret<String>>,
    settings_error: bool,
}

impl WeatherSource {
    pub fn new() -> SourceDescriptor<Self> {
        let settings = Settings::load();
        SourceDescriptor::new(Self {
            key: settings::weather_api_key(settings.weather_api_key.as_ref()),
            settings_error: settings.error.is_some(),
        })
    }
}

impl Source for WeatherSource {
    type Key = ();
    type Value = WeatherState;
    type Error = WeatherError;
    type Guard = WorkerGuard;

    fn key(&self) {}

    fn start(
        &self,
        publisher: SourcePublisher<Self>,
        cx: &mut App,
    ) -> Result<Self::Guard, Self::Error> {
        let (publisher, bridge) = publisher.thread_bridge(|value| value, |error| error, cx);
        let key = self
            .key
            .as_ref()
            .map(|key| Secret::new(key.expose().clone()));
        let settings_error = self.settings_error;
        spawn_worker(
            "shell-weather",
            bridge,
            publisher,
            move |publisher, cancellation| {
                weather_worker(publisher, key, settings_error, cancellation)
            },
        )
        .map_err(|_| WeatherError("Could not start weather worker"))
    }
}

fn weather_worker(
    publisher: ThreadPublisher<WeatherState, WeatherError>,
    key: Option<Secret<String>>,
    settings_error: bool,
    cancelled: Cancellation,
) -> Result<(), WeatherError> {
    if settings_error {
        publish_weather(
            &publisher,
            WeatherState {
                temperature: "ERR".into(),
                status: WeatherStatus::Error,
                ..WeatherState::default()
            },
        )?;
        return Ok(());
    }
    let Some(key) = key else {
        publish_weather(
            &publisher,
            WeatherState {
                status: WeatherStatus::NotConfigured,
                ..WeatherState::default()
            },
        )?;
        return Ok(());
    };
    loop {
        if cancelled.is_cancelled() {
            return Ok(());
        }
        let location = resolve_location(&cancelled);
        if cancelled.is_cancelled() {
            return Ok(());
        }
        let state = match location {
            Ok(location) => {
                let mut result = Err(WeatherError("Weather request failed"));
                for attempt in 0..3 {
                    result = fetch_weather(key.expose(), &location, &cancelled);
                    if result.is_ok() || cancelled.is_cancelled() {
                        break;
                    }
                    if attempt < 2 && !wait_or_cancel(Duration::from_secs(10), &cancelled) {
                        return Ok(());
                    }
                }
                if cancelled.is_cancelled() {
                    return Ok(());
                }
                let mut state = result.unwrap_or_else(|_| WeatherState {
                    temperature: "ERR".into(),
                    status: WeatherStatus::Error,
                    ..WeatherState::default()
                });
                state.location = Some(location.public());
                state
            }
            Err(_) => WeatherState {
                temperature: "ERR".into(),
                status: WeatherStatus::Error,
                ..WeatherState::default()
            },
        };
        if cancelled.is_cancelled() {
            return Ok(());
        }
        publish_weather(&publisher, state)?;
        if !wait_or_cancel(UPDATE_INTERVAL, &cancelled) {
            return Ok(());
        }
    }
}

fn publish_weather(
    publisher: &ThreadPublisher<WeatherState, WeatherError>,
    state: WeatherState,
) -> Result<(), WeatherError> {
    publisher
        .publish(state)
        .map_err(|_| WeatherError("Weather source is inactive"))
}

fn fetch_weather(
    key: &str,
    location: &ResolvedLocation,
    cancelled: &Cancellation,
) -> Result<WeatherState, WeatherError> {
    if key.trim().is_empty() {
        return Err(WeatherError("Weather is not configured"));
    }
    let url = format!(
        "https://api.openweathermap.org/data/2.5/weather?lat={:.4}&lon={:.4}&appid={}&units=metric&lang=ja",
        location.latitude,
        location.longitude,
        percent_encode(key)
    );
    let output = curl(&url, cancelled)?;
    let response: WeatherResponse =
        serde_json::from_slice(&output).map_err(|_| WeatherError("Invalid weather response"))?;
    let weather = response
        .weather
        .first()
        .ok_or(WeatherError("Weather response has no condition"))?;
    let condition = weather_condition(&weather.icon);
    let temperature = response
        .main
        .temp
        .filter(|temperature| temperature.is_finite())
        .map(|temperature| format!("{}℃", temperature.round() as i32))
        .ok_or(WeatherError("Weather response has no temperature"))?;
    let reverse_url = format!(
        "https://api.openweathermap.org/geo/1.0/reverse?lat={:.4}&lon={:.4}&limit=1&appid={}",
        location.latitude,
        location.longitude,
        percent_encode(key)
    );
    let place = curl_with_timeout(&reverse_url, cancelled, Duration::from_secs(3))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<ReverseLocation>>(&bytes).ok())
        .and_then(|results| results.into_iter().next())
        .map(ReverseLocation::details)
        .or_else(|| location.ip_names());
    Ok(WeatherState {
        condition,
        temperature,
        status: WeatherStatus::Ready,
        location: None,
        details: Some(WeatherDetails {
            description: weather
                .description
                .as_str()
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            feels_like_c: response
                .main
                .supplemental
                .get("feels_like")
                .and_then(finite_f64),
            humidity_percent: response
                .main
                .supplemental
                .get("humidity")
                .and_then(u32_value),
            wind_speed_mps: response.wind.get("speed").and_then(finite_f64),
            pressure_hpa: response
                .main
                .supplemental
                .get("pressure")
                .and_then(u32_value),
            prefecture: place.as_ref().and_then(|place| place.0.clone()),
            city: place.and_then(|place| place.1),
        }),
    })
}

#[derive(Deserialize)]
struct WeatherResponse {
    weather: Vec<WeatherResponseCondition>,
    main: WeatherTemperature,
    #[serde(default)]
    wind: serde_json::Value,
}

#[derive(Deserialize)]
struct WeatherResponseCondition {
    icon: String,
    #[serde(default)]
    description: serde_json::Value,
}

#[derive(Deserialize)]
struct WeatherTemperature {
    temp: Option<f64>,
    #[serde(flatten)]
    supplemental: serde_json::Map<String, serde_json::Value>,
}

fn finite_f64(value: &serde_json::Value) -> Option<f64> {
    value.as_f64().filter(|value| value.is_finite())
}

fn u32_value(value: &serde_json::Value) -> Option<u32> {
    value.as_u64().and_then(|value| u32::try_from(value).ok())
}

#[derive(Deserialize)]
struct ReverseLocation {
    state: Option<String>,
    name: Option<String>,
    local_names: Option<ReverseLocalNames>,
}

#[derive(Deserialize)]
struct ReverseLocalNames {
    ja: Option<String>,
}

impl ReverseLocation {
    fn details(self) -> (Option<String>, Option<String>) {
        let city = self
            .local_names
            .and_then(|names| names.ja)
            .filter(|value| !value.trim().is_empty())
            .or_else(|| self.name.filter(|value| !value.trim().is_empty()));
        let prefecture = self.state.filter(|value| !value.trim().is_empty());
        (prefecture, city)
    }
}

#[derive(Clone)]
struct ResolvedLocation {
    latitude: f64,
    longitude: f64,
    source: WeatherLocationSource,
    accuracy_m: Option<f64>,
    ip_region: Option<String>,
    ip_city: Option<String>,
}

impl ResolvedLocation {
    fn public(&self) -> WeatherLocation {
        WeatherLocation {
            latitude: self.latitude,
            longitude: self.longitude,
            source: self.source,
            accuracy_m: self.accuracy_m,
        }
    }

    fn ip_names(&self) -> Option<(Option<String>, Option<String>)> {
        (self.source == WeatherLocationSource::Ip)
            .then(|| (self.ip_region.clone(), self.ip_city.clone()))
            .filter(|(region, city)| region.is_some() && city.is_some())
    }
}

fn weather_condition(code: &str) -> WeatherCondition {
    match code {
        "01d" => WeatherCondition::ClearDay,
        "01n" => WeatherCondition::ClearNight,
        "02d" => WeatherCondition::CloudyDay,
        "02n" => WeatherCondition::CloudyNight,
        "03d" | "04d" => WeatherCondition::CloudyDay,
        "03n" | "04n" => WeatherCondition::CloudyNight,
        "09d" | "09n" => WeatherCondition::ShowerRain,
        "10d" => WeatherCondition::RainDay,
        "10n" => WeatherCondition::RainNight,
        "11d" | "11n" => WeatherCondition::Thunder,
        "13d" | "13n" => WeatherCondition::Snow,
        "50d" | "50n" => WeatherCondition::Fog,
        _ => WeatherCondition::Unknown,
    }
}

fn resolve_location(cancelled: &Cancellation) -> Result<ResolvedLocation, WeatherError> {
    if let Ok(location) = futures_lite::future::block_on(geoclue_location()) {
        return Ok(location);
    }
    let output = curl("https://ipwho.is/", cancelled)?;
    let location: IpLocation =
        serde_json::from_slice(&output).map_err(|_| WeatherError("Invalid location response"))?;
    match (location.success, location.latitude, location.longitude) {
        (Some(false), _, _) | (_, None, _) | (_, _, None) => {
            Err(WeatherError("Location is unavailable"))
        }
        (_, Some(latitude), Some(longitude)) if valid_coordinates(latitude, longitude) => {
            Ok(ResolvedLocation {
                latitude,
                longitude,
                source: WeatherLocationSource::Ip,
                accuracy_m: None,
                ip_region: location.region.filter(|value| !value.is_empty()),
                ip_city: location.city.filter(|value| !value.is_empty()),
            })
        }
        _ => Err(WeatherError("Invalid location coordinates")),
    }
}

#[derive(Deserialize)]
struct IpLocation {
    success: Option<bool>,
    latitude: Option<f64>,
    longitude: Option<f64>,
    region: Option<String>,
    city: Option<String>,
}

fn valid_coordinates(latitude: f64, longitude: f64) -> bool {
    latitude.is_finite()
        && longitude.is_finite()
        && (-90.0..=90.0).contains(&latitude)
        && (-180.0..=180.0).contains(&longitude)
}

async fn geoclue_location() -> Result<ResolvedLocation, WeatherError> {
    let fix = futures_lite::future::race(acquire_geoclue_fix(), async {
        async_io::Timer::after(Duration::from_secs(15)).await;
        Err(WeatherError("GeoClue request timed out"))
    })
    .await?;
    if !valid_coordinates(fix.latitude, fix.longitude) {
        best_effort_geoclue_stop(&fix).await;
        return Err(WeatherError("Invalid GeoClue coordinates"));
    }
    let accuracy_m = best_effort_geoclue_accuracy(&fix).await;
    best_effort_geoclue_stop(&fix).await;
    Ok(ResolvedLocation {
        latitude: fix.latitude,
        longitude: fix.longitude,
        source: WeatherLocationSource::GeoClue,
        accuracy_m,
        ip_region: None,
        ip_city: None,
    })
}

struct GeoClueFix {
    connection: zbus::Connection,
    client: zbus::zvariant::OwnedObjectPath,
    location: zbus::zvariant::OwnedObjectPath,
    latitude: f64,
    longitude: f64,
}

async fn acquire_geoclue_fix() -> Result<GeoClueFix, WeatherError> {
    use zbus::{Connection, Proxy};

    let connection = Connection::system()
        .await
        .map_err(|_| WeatherError("Could not connect to GeoClue"))?;
    let manager = Proxy::new(
        &connection,
        "org.freedesktop.GeoClue2",
        "/org/freedesktop/GeoClue2/Manager",
        "org.freedesktop.GeoClue2.Manager",
    )
    .await
    .map_err(|_| WeatherError("Could not access GeoClue"))?;
    let client: zbus::zvariant::OwnedObjectPath = manager
        .call("GetClient", &())
        .await
        .map_err(|_| WeatherError("GeoClue client unavailable"))?;
    let client_proxy = Proxy::new(
        &connection,
        "org.freedesktop.GeoClue2",
        client.as_str(),
        "org.freedesktop.GeoClue2.Client",
    )
    .await
    .map_err(|_| WeatherError("GeoClue client unavailable"))?;
    client_proxy
        .set_property("DesktopId", "ags-topbar")
        .await
        .map_err(|_| WeatherError("Could not configure GeoClue"))?;
    client_proxy
        .set_property("RequestedAccuracyLevel", 4u32)
        .await
        .map_err(|_| WeatherError("Could not configure GeoClue"))?;
    client_proxy
        .call::<_, _, ()>("Start", &())
        .await
        .map_err(|_| WeatherError("GeoClue location request failed"))?;
    let location: zbus::zvariant::OwnedObjectPath = client_proxy
        .get_property("Location")
        .await
        .map_err(|_| WeatherError("GeoClue location unavailable"))?;
    let location_proxy = Proxy::new(
        &connection,
        "org.freedesktop.GeoClue2",
        location.as_str(),
        "org.freedesktop.GeoClue2.Location",
    )
    .await
    .map_err(|_| WeatherError("GeoClue location unavailable"))?;
    let latitude: f64 = location_proxy
        .get_property("Latitude")
        .await
        .map_err(|_| WeatherError("GeoClue location unavailable"))?;
    let longitude: f64 = location_proxy
        .get_property("Longitude")
        .await
        .map_err(|_| WeatherError("GeoClue location unavailable"))?;
    Ok(GeoClueFix {
        connection,
        client,
        location,
        latitude,
        longitude,
    })
}

async fn best_effort_geoclue_accuracy(fix: &GeoClueFix) -> Option<f64> {
    use zbus::Proxy;

    futures_lite::future::race(
        async {
            let proxy = Proxy::new(
                &fix.connection,
                "org.freedesktop.GeoClue2",
                fix.location.as_str(),
                "org.freedesktop.GeoClue2.Location",
            )
            .await
            .ok()?;
            proxy
                .get_property::<f64>("Accuracy")
                .await
                .ok()
                .filter(|accuracy| accuracy.is_finite() && *accuracy > 0.0)
        },
        async {
            async_io::Timer::after(Duration::from_secs(1)).await;
            None
        },
    )
    .await
}

async fn best_effort_geoclue_stop(fix: &GeoClueFix) {
    use zbus::Proxy;

    let _ = futures_lite::future::race(
        async {
            if let Ok(proxy) = Proxy::new(
                &fix.connection,
                "org.freedesktop.GeoClue2",
                fix.client.as_str(),
                "org.freedesktop.GeoClue2.Client",
            )
            .await
            {
                let _ = proxy.call::<_, _, ()>("Stop", &()).await;
            }
        },
        async {
            async_io::Timer::after(Duration::from_secs(1)).await;
        },
    )
    .await;
}

fn curl(url: &str, cancelled: &Cancellation) -> Result<Vec<u8>, WeatherError> {
    curl_with_timeout(url, cancelled, Duration::from_secs(20))
}

fn curl_with_timeout(
    url: &str,
    cancelled: &Cancellation,
    timeout: Duration,
) -> Result<Vec<u8>, WeatherError> {
    if cancelled.is_cancelled() {
        return Err(WeatherError("Weather request cancelled"));
    }
    let timeout = timeout.as_secs().to_string();
    let mut child = Command::new("curl")
        .args([
            "--config",
            "-",
            "--silent",
            "--show-error",
            "--fail",
            "--max-time",
            &timeout,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| WeatherError("Could not start curl"))?;
    let config = format!("url = \"{}\"\n", config_escape(url));
    if let Some(mut stdin) = child.stdin.take()
        && stdin.write_all(config.as_bytes()).is_err()
    {
        terminate(&mut child);
        return Err(WeatherError("Could not configure curl"));
    }
    let Some(mut stdout) = child.stdout.take() else {
        terminate(&mut child);
        return Err(WeatherError("curl output unavailable"));
    };
    let reader = thread::Builder::new()
        .name("shell-weather-output".into())
        .spawn(move || {
            let mut output = Vec::new();
            stdout.read_to_end(&mut output).map(|_| output)
        })
        .map_err(|_| {
            terminate(&mut child);
            WeatherError("Could not start curl output reader")
        })?;
    loop {
        if cancelled.is_cancelled() {
            terminate(&mut child);
            let _ = reader.join();
            return Err(WeatherError("Weather request cancelled"));
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => {
                let _ = reader.join();
                return Err(WeatherError("HTTP request failed"));
            }
            Ok(None) => thread::sleep(Duration::from_millis(50)),
            Err(_) => {
                terminate(&mut child);
                let _ = reader.join();
                return Err(WeatherError("Could not wait for curl"));
            }
        }
    }
    reader
        .join()
        .map_err(|_| WeatherError("Could not read curl output"))?
        .map_err(|_| WeatherError("Could not read curl output"))
}

fn config_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn percent_encode(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            output.push(byte as char);
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

fn wait_or_cancel(duration: Duration, cancelled: &Cancellation) -> bool {
    let end = std::time::Instant::now() + duration;
    while !cancelled.is_cancelled() {
        let remaining = end.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return true;
        }
        thread::sleep(remaining.min(Duration::from_millis(100)));
    }
    false
}

fn terminate(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_weather_codes_and_encodes_query_secrets() {
        assert_eq!(weather_condition("01d"), WeatherCondition::ClearDay);
        assert_eq!(weather_condition("01n"), WeatherCondition::ClearNight);
        assert_eq!(weather_condition("02d"), WeatherCondition::CloudyDay);
        assert_eq!(weather_condition("02n"), WeatherCondition::CloudyNight);
        assert_eq!(weather_condition("04d"), WeatherCondition::CloudyDay);
        assert_eq!(weather_condition("09n"), WeatherCondition::ShowerRain);
        assert_eq!(weather_condition("10d"), WeatherCondition::RainDay);
        assert_eq!(weather_condition("10n"), WeatherCondition::RainNight);
        assert_eq!(weather_condition("11d"), WeatherCondition::Thunder);
        assert_eq!(weather_condition("13n"), WeatherCondition::Snow);
        assert_eq!(weather_condition("50n"), WeatherCondition::Fog);
        assert_eq!(weather_condition("unexpected"), WeatherCondition::Unknown);
        assert_eq!(percent_encode("a+b&c"), "a%2Bb%26c");
        assert_eq!(config_escape("a\"b"), "a\\\"b");
    }

    #[test]
    fn rejects_non_finite_or_out_of_range_coordinates() {
        assert!(valid_coordinates(0., 0.));
        assert!(valid_coordinates(-90., 180.));
        assert!(!valid_coordinates(f64::NAN, 0.));
        assert!(!valid_coordinates(90.1, 0.));
        assert!(!valid_coordinates(0., -180.1));
    }

    #[test]
    fn parses_current_weather_optional_fields() {
        let response: WeatherResponse = serde_json::from_str(
            r#"{
                "weather":[{"icon":"10d","description":"小雨"}],
                "main":{"temp":18.4,"feels_like":17.1,"humidity":72,"pressure":1008},
                "wind":{"speed":3.5}
            }"#,
        )
        .unwrap();
        assert_eq!(response.weather[0].description.as_str(), Some("小雨"));
        assert_eq!(
            response
                .main
                .supplemental
                .get("feels_like")
                .and_then(finite_f64),
            Some(17.1)
        );
        assert_eq!(
            response
                .main
                .supplemental
                .get("humidity")
                .and_then(u32_value),
            Some(72)
        );
        assert_eq!(
            response
                .main
                .supplemental
                .get("pressure")
                .and_then(u32_value),
            Some(1008)
        );
        assert_eq!(response.wind.get("speed").and_then(finite_f64), Some(3.5));

        let sparse: WeatherResponse =
            serde_json::from_str(r#"{"weather":[{"icon":"01d"}],"main":{"temp":18.4}}"#).unwrap();
        assert!(sparse.weather[0].description.is_null());
        assert_eq!(
            sparse
                .main
                .supplemental
                .get("feels_like")
                .and_then(finite_f64),
            None
        );
        assert_eq!(sparse.wind.get("speed").and_then(finite_f64), None);
    }

    #[test]
    fn null_or_invalid_supplemental_fields_do_not_invalidate_weather() {
        let response: WeatherResponse = serde_json::from_str(
            r#"{
                "weather":[{"icon":"01d","description":42}],
                "main":{"temp":18.4,"feels_like":"invalid","humidity":-1,"pressure":4294967296},
                "wind":null
            }"#,
        )
        .unwrap();
        assert_eq!(response.weather[0].icon, "01d");
        assert_eq!(response.main.temp, Some(18.4));
        assert_eq!(
            response
                .main
                .supplemental
                .get("feels_like")
                .and_then(finite_f64),
            None
        );
        assert_eq!(
            response
                .main
                .supplemental
                .get("humidity")
                .and_then(u32_value),
            None
        );
        assert_eq!(response.wind, serde_json::Value::Null);
    }

    #[test]
    fn reverse_lookup_names_are_optional_and_prefer_japanese() {
        let result: Vec<ReverseLocation> = serde_json::from_str(
            r#"[{"state":"東京都","name":"Tokyo","local_names":{"ja":"東京"}}]"#,
        )
        .unwrap();
        assert_eq!(
            result.into_iter().next().map(ReverseLocation::details),
            Some((Some("東京都".into()), Some("東京".into())))
        );
        let result: Vec<ReverseLocation> = serde_json::from_str(r#"[{"name":"Tokyo"}]"#).unwrap();
        assert_eq!(
            result.into_iter().next().map(ReverseLocation::details),
            Some((None, Some("Tokyo".into())))
        );
        assert!(serde_json::from_str::<Vec<ReverseLocation>>("invalid").is_err());
        assert!(
            serde_json::from_str::<Vec<ReverseLocation>>("[]")
                .unwrap()
                .into_iter()
                .next()
                .is_none()
        );
    }

    #[test]
    fn reverse_geocoding_uses_only_provided_state_and_prefers_japanese_city() {
        let details = |json: &str| {
            serde_json::from_str::<ReverseLocation>(json)
                .unwrap()
                .details()
        };
        assert_eq!(
            details(r#"{"name":"京都市"}"#),
            (None, Some("京都市".into()))
        );
        assert_eq!(
            details(r#"{"state":"  ","name":"京都市"}"#),
            (None, Some("京都市".into()))
        );
        assert_eq!(
            details(r#"{"state":"京都府","name":"Kyoto","local_names":{"ja":"京都市"}}"#),
            (Some("京都府".into()), Some("京都市".into()))
        );
    }

    #[test]
    fn ip_location_fallback_requires_region_and_city_from_same_fix() {
        let location = ResolvedLocation {
            latitude: 35.0,
            longitude: 139.0,
            source: WeatherLocationSource::Ip,
            accuracy_m: None,
            ip_region: Some("東京都".into()),
            ip_city: None,
        };
        assert_eq!(location.ip_names(), None);
        let location = ResolvedLocation {
            ip_city: Some("東京".into()),
            ..location
        };
        assert_eq!(
            location.ip_names(),
            Some((Some("東京都".into()), Some("東京".into())))
        );
    }

    #[test]
    fn respects_cancellation_before_starting_http_request() {
        let cancelled = test_cancellation();
        assert!(curl("https://example.invalid", &cancelled).is_err());
    }

    fn test_cancellation() -> Cancellation {
        use bkss_core::{ResourceLease, ResourceScope};
        use bkss_integration::{
            Source, SourceDescriptor, SourcePublisher,
            base::{WorkerGuard, spawn_worker},
        };
        use gpui::{App, TestAppContext};
        use std::sync::mpsc;

        struct CancellationSource(mpsc::SyncSender<Cancellation>);
        impl Source for CancellationSource {
            type Key = ();
            type Value = ();
            type Error = std::io::Error;
            type Guard = WorkerGuard;
            fn key(&self) {}
            fn start(
                &self,
                publisher: SourcePublisher<Self>,
                cx: &mut App,
            ) -> std::io::Result<Self::Guard> {
                let (publisher, bridge) = publisher.thread_bridge(|value| value, |error| error, cx);
                let sender = self.0.clone();
                spawn_worker(
                    "weather-cancellation-test",
                    bridge,
                    publisher,
                    move |_, token| {
                        sender
                            .send(token.clone())
                            .map_err(|_| std::io::Error::other("cancellation receiver dropped"))?;
                        futures_lite::future::block_on(token.cancelled());
                        Ok(())
                    },
                )
            }
        }

        let cx = TestAppContext::single();
        cx.dispatcher.allow_parking();
        let scope = cx.update(ResourceScope::new);
        let (sender, receiver) = mpsc::sync_channel(1);
        let descriptor = SourceDescriptor::new(CancellationSource(sender));
        let lease: ResourceLease<()> = cx.update(|cx| scope.acquire(&descriptor, cx).unwrap());
        let token = receiver.recv_timeout(Duration::from_secs(1)).unwrap();
        drop(lease);
        token
    }
}
