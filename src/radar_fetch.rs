//! Shared radar fetching for the TUI and the device HTTP server.
//!
//! One code path builds radar frames: official ECCC GeoMet first when it
//! covers the view, then RainViewer as cross-check partner and fallback. Both
//! the TUI radar worker and `--serve` call `build_radar`, so the device sees
//! the same frames, colours and cache as the terminal.

use std::collections::HashMap;

use tokio::task::JoinSet;

use crate::api::rainviewer::{self, RadarFrameRef, RadarIndex, Tile};
use crate::api::now_unix;
use crate::app::{RadarReady, RadarRequest};
use crate::cache::Cache;
use crate::crosscheck;
use crate::radar::{self, GRID_COLS, GRID_ROWS};
use crate::sources::{radar_eccc, SourceId};

pub const RADAR_INDEX_TTL: i64 = 300;
pub const MAX_TILE_CACHE: usize = 400;

pub async fn ensure_rv_index(
    client: &reqwest::Client,
    cache: &Cache,
    now: i64,
    index: &mut Option<(i64, RadarIndex)>,
) -> Result<(), String> {
    let need_index = match index {
        Some((at, _)) => !Cache::is_fresh(*at, now, RADAR_INDEX_TTL),
        None => true,
    };
    if need_index {
        match rainviewer::fetch_index(client).await {
            Ok(idx) => {
                cache.put("radar_index", now, &idx);
                *index = Some((now, idx));
            }
            Err(e) => {
                if index.is_none() {
                    if let Some(c) = cache.get::<RadarIndex>("radar_index") {
                        *index = Some((c.fetched_at, c.value));
                    }
                }
                if index.is_none() {
                    return Err(e);
                }
            }
        }
    }
    Ok(())
}

/// Download every missing tile for `frames` into the in-memory tile cache.
/// Returns (tiles needed, tiles fetched OK, first error).
pub async fn load_rv_tiles(
    client: &reqwest::Client,
    tiles: &mut HashMap<(String, u8, u32, u32), Tile>,
    idx: &RadarIndex,
    view: &radar::RadarView,
    frames: &[RadarFrameRef],
) -> (usize, usize, Option<String>) {
    let needed = radar::tiles_needed(view, GRID_COLS, GRID_ROWS);
    let mut missing: Vec<(String, u8, u32, u32, String)> = Vec::new();
    for f in frames {
        for &(tz, x, y) in &needed {
            if !tiles.contains_key(&(f.path.clone(), tz, x, y)) {
                missing.push((f.path.clone(), tz, x, y, idx.tile_url(f, tz, x, y)));
            }
        }
    }
    let missing_count = missing.len();
    let mut set = JoinSet::new();
    for (path, tz, x, y, url) in missing {
        let client = client.clone();
        set.spawn(async move { (path, tz, x, y, rainviewer::fetch_tile(&client, &url).await) });
    }
    let mut ok_count = 0usize;
    let mut first_err: Option<String> = None;
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok((path, tz, x, y, Ok(tile))) => {
                ok_count += 1;
                tiles.insert((path, tz, x, y), tile);
            }
            Ok((_, _, _, _, Err(e))) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(format!("tile task failed: {e}"));
                }
            }
        }
    }
    (missing_count, ok_count, first_err)
}

/// Third-party RainViewer loop (up to 12 past frames + nowcast frames).
pub async fn rainviewer_frames(
    client: &reqwest::Client,
    cache: &Cache,
    req: &RadarRequest,
    tiles: &mut HashMap<(String, u8, u32, u32), Tile>,
    index: &mut Option<(i64, RadarIndex)>,
) -> Result<Vec<radar::SampledFrame>, String> {
    let now = now_unix();
    ensure_rv_index(client, cache, now, index).await?;
    let idx = &index.as_ref().expect("index loaded above").1;

    // Last 12 past frames plus any nowcast frames (RainViewer sends nowcast only sometimes).
    let past: Vec<&RadarFrameRef> = idx.past().collect();
    let start = past.len().saturating_sub(12);
    let mut frames: Vec<RadarFrameRef> = past[start..].iter().map(|f| (*f).clone()).collect();
    frames.extend(idx.frames.iter().filter(|f| f.is_forecast).take(4).cloned());
    if frames.is_empty() {
        return Err("Radar index has no frames".into());
    }
    let (missing_count, ok_count, first_err) = load_rv_tiles(client, tiles, idx, &req.view, &frames).await;
    if missing_count > 0 && ok_count == 0 {
        return Err(first_err.unwrap_or_else(|| "Radar tiles could not be loaded".into()));
    }
    let mut sampled = Vec::with_capacity(frames.len());
    for f in &frames {
        let path = f.path.clone();
        let sf = radar::sample_frame_product(&req.view, GRID_COLS, GRID_ROWS, f.time, f.is_forecast, |z, x, y| {
            tiles.get(&(path.clone(), z, x, y))
        }, req.product);
        sampled.push(sf);
    }
    Ok(sampled)
}

/// Coverage share of the latest RainViewer frame (best effort, used only for the cross-check).
pub async fn rainviewer_latest_coverage(
    client: &reqwest::Client,
    cache: &Cache,
    req: &RadarRequest,
    tiles: &mut HashMap<(String, u8, u32, u32), Tile>,
    index: &mut Option<(i64, RadarIndex)>,
) -> Result<f64, String> {
    let now = now_unix();
    ensure_rv_index(client, cache, now, index).await?;
    let idx = &index.as_ref().expect("index loaded above").1;
    let latest = idx.past().last().cloned().ok_or("RainViewer index has no past frames")?;
    let frames = vec![latest];
    let (_, _, first_err) = load_rv_tiles(client, tiles, idx, &req.view, &frames).await;
    let f = &frames[0];
    let path = f.path.clone();
    let sf = radar::sample_frame(&req.view, GRID_COLS, GRID_ROWS, f.time, f.is_forecast, |z, x, y| {
        tiles.get(&(path.clone(), z, x, y))
    });
    if first_err.is_some() && sf.segs.iter().all(|s| s.is_none()) {
        return Err(first_err.unwrap_or_default());
    }
    Ok(radar::frame_coverage_pct(&sf))
}

pub async fn build_radar(
    client: &reqwest::Client,
    cache: &Cache,
    req: &RadarRequest,
    tiles: &mut HashMap<(String, u8, u32, u32), Tile>,
    index: &mut Option<(i64, RadarIndex)>,
) -> Result<RadarReady, String> {
    let now = now_unix();
    if tiles.len() > MAX_TILE_CACHE {
        tiles.clear();
    }

    // Official tier first: ECCC GeoMet radar mosaic (rain + snow), when it covers the view.
    let mut official_err: Option<String> = None;
    if req.official_first && radar_eccc::covers(req.view.center_lat, req.view.center_lon) {
        match radar_eccc::fetch_radar_frames(client, &req.view, GRID_COLS, GRID_ROWS, now, req.product).await {
            Ok(frames) if !frames.is_empty() => {
                let official_pct = radar::frame_coverage_pct(frames.last().expect("non-empty"));
                // Third-party coverage for the cross-check; failure just means no radar cross-check.
                let xcheck = match rainviewer_latest_coverage(client, cache, req, tiles, index).await {
                    Ok(third_pct) => Some(crosscheck::compare_radar_coverage(official_pct, third_pct)),
                    Err(_) => None,
                };
                return Ok(RadarReady { frames, source: SourceId::EcccRadar.info(), xcheck });
            }
            Ok(_) => official_err = Some("GeoMet radar returned no frames".into()),
            Err(e) => official_err = Some(e),
        }
    }

    // Third-party tier: RainViewer (fallback when official fails or does not cover).
    match rainviewer_frames(client, cache, req, tiles, index).await {
        Ok(frames) => Ok(RadarReady { frames, source: SourceId::RainViewer.info(), xcheck: None }),
        Err(e) => Err(match official_err {
            Some(oe) => format!("{oe}; RainViewer fallback failed: {e}"),
            None => e,
        }),
    }
}
