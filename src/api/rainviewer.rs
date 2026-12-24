//! RainViewer radar: public frame index + PNG tiles (no key).
//!
//! Index:  https://api.rainviewer.com/public/weather-maps.json
//! Tile:   {host}{path}/256/{z}/{x}/{y}/4/1_1.png

use serde::{Deserialize, Serialize};

use crate::api::status_error;

const MAPS_URL: &str = "https://api.rainviewer.com/public/weather-maps.json";
pub const TILE_SIZE: u32 = 256;
/// RainViewer color scheme 4 (classic green/yellow/red rain, blue/white snow).
pub const COLOR_SCHEME: u8 = 4;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RadarFrameRef {
    /// Unix timestamp (UTC seconds).
    pub time: i64,
    /// Path prefix, e.g. "/v2/radar/84de3686f480".
    pub path: String,
    #[serde(default)]
    pub is_forecast: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RadarIndex {
    pub host: String,
    pub generated: i64,
    pub frames: Vec<RadarFrameRef>,
}

impl RadarIndex {
    pub fn past(&self) -> impl Iterator<Item = &RadarFrameRef> {
        self.frames.iter().filter(|f| !f.is_forecast)
    }

    pub fn tile_url(&self, frame: &RadarFrameRef, z: u8, x: u32, y: u32) -> String {
        format!(
            "{}{}/{}/{}/{}/{}/{}/1_1.png",
            self.host, frame.path, TILE_SIZE, z, x, y, COLOR_SCHEME
        )
    }
}

#[derive(Debug, Deserialize)]
struct RawFrame {
    time: i64,
    path: String,
}

#[derive(Debug, Deserialize)]
struct RawRadar {
    #[serde(default)]
    past: Vec<RawFrame>,
    #[serde(default)]
    nowcast: Vec<RawFrame>,
}

#[derive(Debug, Deserialize)]
struct RawMaps {
    #[serde(default)]
    generated: i64,
    host: String,
    radar: RawRadar,
}

pub fn parse_maps(text: &str) -> Result<RadarIndex, String> {
    let raw: RawMaps = serde_json::from_str(text).map_err(|e| format!("RainViewer index decode failed: {e}"))?;
    let mut frames = Vec::new();
    for f in raw.radar.past {
        frames.push(RadarFrameRef { time: f.time, path: f.path, is_forecast: false });
    }
    for f in raw.radar.nowcast {
        frames.push(RadarFrameRef { time: f.time, path: f.path, is_forecast: true });
    }
    if frames.is_empty() {
        return Err("RainViewer returned no radar frames".into());
    }
    frames.sort_by_key(|f| f.time);
    Ok(RadarIndex { host: raw.host, generated: raw.generated, frames })
}

pub async fn fetch_index(client: &reqwest::Client) -> Result<RadarIndex, String> {
    let resp = client.get(MAPS_URL).send().await.map_err(|e| format!("RainViewer index failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(status_error("RainViewer", resp.status()));
    }
    let text = resp.text().await.map_err(|e| format!("RainViewer index read failed: {e}"))?;
    parse_maps(&text)
}

/// Decoded RGBA tile, always `size x size x 4` bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    pub size: u32,
    pub rgba: Vec<u8>,
}

impl Tile {
    /// Pixel at (x, y) as RGBA. Out-of-range returns fully transparent.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        if x >= self.size || y >= self.size {
            return [0, 0, 0, 0];
        }
        let i = ((y * self.size + x) * 4) as usize;
        [self.rgba[i], self.rgba[i + 1], self.rgba[i + 2], self.rgba[i + 3]]
    }
}

/// Decode a PNG tile into 8-bit RGBA.
pub fn decode_png(bytes: &[u8]) -> Result<Tile, String> {
    let mut decoder = png::Decoder::new(bytes);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|e| format!("Bad radar tile: {e}"))?;
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).map_err(|e| format!("Bad radar tile: {e}"))?;
    let (w, h) = (info.width, info.height);
    if w == 0 || h == 0 || w > 1024 || h > 1024 {
        return Err(format!("Unexpected radar tile size {w}x{h}"));
    }
    let src = &buf[..info.buffer_size()];
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    match info.color_type {
        png::ColorType::Rgba => rgba.extend_from_slice(src),
        png::ColorType::Rgb => {
            for px in src.chunks_exact(3) {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for px in src.chunks_exact(2) {
                rgba.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
        }
        png::ColorType::Grayscale => {
            for px in src {
                rgba.extend_from_slice(&[*px, *px, *px, 255]);
            }
        }
        other => return Err(format!("Unsupported radar tile color type {other:?}")),
    }
    if rgba.len() != (w * h * 4) as usize {
        return Err("Radar tile data size mismatch".into());
    }
    Ok(Tile { size: w, rgba })
}

pub async fn fetch_tile(client: &reqwest::Client, url: &str) -> Result<Tile, String> {
    let resp = client.get(url).send().await.map_err(|e| format!("Radar tile fetch failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(status_error("RainViewer tile", resp.status()));
    }
    let bytes = resp.bytes().await.map_err(|e| format!("Radar tile read failed: {e}"))?;
    decode_png(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const INDEX_JSON: &str = r#"{"version":"2.0","generated":1798109733,"host":"https://tilecache.rainviewer.com",
        "radar":{"past":[{"time":1798102800,"path":"/v2/radar/aaa"},{"time":1798102200,"path":"/v2/radar/bbb"}],
        "nowcast":[{"time":1798110000,"path":"/v2/radar/ccc"}]}}"#;

    #[test]
    fn parses_index_and_builds_tile_url() {
        let idx = parse_maps(INDEX_JSON).unwrap();
        assert_eq!(idx.host, "https://tilecache.rainviewer.com");
        assert_eq!(idx.frames.len(), 3);
        // Sorted by time; past frames come first.
        assert_eq!(idx.past().count(), 2);
        assert_eq!(idx.frames[0].path, "/v2/radar/bbb");
        assert!(idx.frames[2].is_forecast);
        assert_eq!(
            idx.tile_url(&idx.frames[0], 6, 14, 22),
            "https://tilecache.rainviewer.com/v2/radar/bbb/256/6/14/22/4/1_1.png"
        );
    }

    #[test]
    fn empty_index_is_an_error() {
        let err = parse_maps(r#"{"host":"https://x","radar":{"past":[],"nowcast":[]}}"#).unwrap_err();
        assert!(err.contains("no radar frames"));
    }

    #[test]
    fn decodes_rgba_png() {
        // Build a 2x1 RGBA PNG by hand.
        let mut bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut bytes, 2, 1);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[10, 20, 30, 255, 40, 50, 60, 0]).unwrap();
        }
        let tile = decode_png(&bytes).unwrap();
        assert_eq!(tile.size, 2);
        assert_eq!(tile.pixel(0, 0), [10, 20, 30, 255]);
        assert_eq!(tile.pixel(1, 0), [40, 50, 60, 0]);
        assert_eq!(tile.pixel(5, 5), [0, 0, 0, 0]);
    }

    #[test]
    fn rejects_garbage() {
        assert!(decode_png(b"not a png").is_err());
    }
}
