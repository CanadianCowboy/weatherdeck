//! Integration tests against the public library API: tool registry +
//! intelligence layer + rule fallback, using the captured API fixtures.

use std::future::Future;
use std::pin::Pin;

use serde_json::json;
use weather_tui::ai::backend::BoxFuture;
use weather_tui::ai::tools::{self, ToolContext};
use weather_tui::ai::{BriefSource, Intelligence, ModelBackend};
use weather_tui::api::open_meteo::{parse_forecast, RawForecast};
use weather_tui::config::{SavedLocation, UnitsSetting};
use weather_tui::units::Units;

fn weather() -> weather_tui::api::open_meteo::WeatherData {
    let raw: RawForecast =
        serde_json::from_str(include_str!("fixtures/open_meteo_forecast.json")).unwrap();
    parse_forecast(&raw, 12_345).unwrap()
}

fn context<'a>(
    loc: &'a SavedLocation,
    w: &'a weather_tui::api::open_meteo::WeatherData,
    alerts: &'a [weather_tui::api::alerts::Alert],
) -> ToolContext<'a> {
    ToolContext {
        location: loc,
        units: Units::for_location(UnitsSetting::Auto, loc),
        weather: w,
        alerts,
        alerts_note: None,
        radar: None,
        source: None,
        crosscheck: None,
        radar_source: None,
        now_unix: w.now_unix(),
        history: None,
        previous: None,
    }
}

struct Canned(Result<String, String>);

impl ModelBackend for Canned {
    fn name(&self) -> String {
        "canned".into()
    }
    fn complete<'a>(&'a self, _system: &'a str, _user: &'a str) -> BoxFuture<'a, Result<String, String>> {
        let reply = self.0.clone();
        Box::pin(async move { reply }) as Pin<Box<dyn Future<Output = _> + Send + 'a>>
    }
}

#[test]
fn tool_registry_answers_every_documented_tool() {
    let (w, loc) = (weather(), SavedLocation::winnipeg());
    let alerts = vec![weather_tui::api::alerts::Alert {
        source: "ECCC".into(),
        event: "Extreme Cold Warning".into(),
        severity: "severe".into(),
        areas: "Winnipeg".into(),
        headline: "Extreme Cold - Winnipeg".into(),
        description: "Wind chill near -40.".into(),
        instruction: String::new(),
        expires: "2026-12-24T18:00:00Z".into(),
        ends: "2026-12-25T12:00:00Z".into(),
    }];
    let ctx = context(&loc, &w, &alerts);
    let catalog = tools::catalog();
    assert_eq!(catalog.as_array().unwrap().len(), tools::TOOLS.len());
    assert_eq!(tools::TOOLS.len(), 9);
    for spec in tools::TOOLS {
        let v = tools::call(&ctx, spec.name, &json!({})).unwrap_or_else(|e| panic!("{}: {e}", spec.name));
        assert!(v.is_object(), "{} did not return an object", spec.name);
    }
    let current = tools::call(&ctx, "get_current", &json!({})).unwrap();
    assert_eq!(current["temp_c"], -12.3);
    let radar = tools::call(&ctx, "get_radar_summary", &json!({})).unwrap();
    assert_eq!(radar["available"], false);
    let changes = tools::call(&ctx, "get_refresh_changes", &json!({})).unwrap();
    assert!(changes["text"].as_str().unwrap().contains("First refresh"));
    let hist = tools::call(&ctx, "get_history_trends", &json!({})).unwrap();
    assert_eq!(hist["available"], false);
}

#[tokio::test]
async fn rules_briefing_without_model_and_with_failing_model() {
    let (w, loc) = (weather(), SavedLocation::winnipeg());
    let ctx = context(&loc, &w, &[]);

    let rules_only = Intelligence::with_backend(None);
    let b = rules_only.brief(&ctx).await;
    assert_eq!(b.source, BriefSource::Rules);
    assert!(b.headline.contains("-12°C"), "{}", b.headline);
    assert!(b.next12h.contains("Temperatures"), "{}", b.next12h);
    assert!(b.changes.contains("First refresh"), "{}", b.changes);
    assert!(b.history.contains("History:"), "{}", b.history);
    assert!(b.note.is_none());

    let failing = Intelligence::with_backend(Some(Box::new(Canned(Err("offline".into())))));
    let b = failing.brief(&ctx).await;
    assert_eq!(b.source, BriefSource::Rules);
    assert!(b.note.as_deref().unwrap().contains("offline"));
    // The fallback still carries the full rule-based result.
    assert!(b.commute.contains("commute"));
    assert!(!b.flags.is_empty());
}

#[tokio::test]
async fn model_reply_replaces_text_but_keeps_safety_fallbacks() {
    let (w, loc) = (weather(), SavedLocation::winnipeg());
    let ctx = context(&loc, &w, &[]);
    let reply = r#"{"headline":"Crisp and cold this morning.","next12h":"Cold and dry for the next 12 hours with a brisk northwest wind.","commute":"Dry roads for the morning commute; dress for wind chill near -20.","flags":[],"radar_hint":""}"#;
    let intel = Intelligence::with_backend(Some(Box::new(Canned(Ok(reply.into())))));
    let b = intel.brief(&ctx).await;
    assert_eq!(b.source, BriefSource::Model("canned".into()));
    assert_eq!(b.headline, "Crisp and cold this morning.");
    // Empty model flags and radar hint fall back to the rules.
    assert!(!b.flags.is_empty());
    assert_eq!(b.radar_hint, "Radar is not loaded yet.");
    // Plain text instead of JSON is rejected and the rules result is shown.
    let intel = Intelligence::with_backend(Some(Box::new(Canned(Ok("Here is the weather...".into())))));
    let b = intel.brief(&ctx).await;
    assert_eq!(b.source, BriefSource::Rules);
    assert!(b.note.is_some());
}
