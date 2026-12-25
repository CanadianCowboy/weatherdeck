// Bedside weather display board: real app firmware.
//
// Hardware: Freenove FNK0103B, ESP32-WROOM-32E, 2.8 inch ST7789 320x240
// landscape (rotation 1), XPT2046 touch, CH340 USB serial.
//
// Data comes from the weather-tui app run with --serve (local network, no
// TLS): /api/state JSON every 60 s and /api/radar + pre-rendered 288x144
// palette-indexed radar frames stored in flash (LittleFS). No WiFi name,
// password or server address is compiled in: they live in NVS and are set
// from the phone setup page.
//
// Screens: NOW / RADAR / HOURLY / WEEKLY, switched by tapping the tab strip.
//
// Memory: no PSRAM. Frames live in flash files, drawn one row at a time
// through a small line buffer. JSON is parsed into fixed arrays with bounds
// checks; unknown and missing keys are skipped.

#include <Arduino.h>
#include <TFT_eSPI.h>
#include <WiFi.h>
#include <WebServer.h>
#include <DNSServer.h>
#include <Preferences.h>
#include <LittleFS.h>
#include <ESPmDNS.h>
#include <time.h>
#include <string.h>
#include <stdlib.h>

// ---------- Panel / pins ----------

#ifndef ROTATION
#define ROTATION 1
#endif

static const int SCREEN_W = 320;
static const int SCREEN_H = 240;
static const int PIN_BACKLIGHT = 21;

// XPT2046 touch pins (Freenove FNK0103B, bit-banged, own pins, not the TFT SPI bus)
static const int PIN_T_CLK = 25;
static const int PIN_T_CS = 33;
static const int PIN_T_DIN = 32;
static const int PIN_T_DOUT = 39;
static const int PIN_T_IRQ = 36;

// Touch calibration. Adjust these if taps miss the tab you touched.
// Raw values come from the XPT2046 (12-bit, 0..4095). The touch controller
// reports in the portrait panel orientation (240x320), whatever the screen
// rotation is. touchMap() converts raw -> portrait, then applies the same
// rotation the TFT uses (ROTATION 0..3), so the mapping follows the panel.
// Raw log from the board: raw 485,923 on the top-left corner target.
static const uint16_t TOUCH_RAW_MIN = 200; // raw value at the panel edge
static const uint16_t TOUCH_RAW_MAX = 3900;
static const int TOUCH_PANEL_W = 240; // native portrait panel size
static const int TOUCH_PANEL_H = 320;
static const bool TOUCH_SWAP_XY = false; // swap the raw X and Y channels
static const bool TOUCH_INVERT_X = false; // flip the portrait X axis
static const bool TOUCH_INVERT_Y = true;  // touch Y reads opposite to panel Y

// ---------- Layout ----------

static const int TAB_Y = 4;
static const int TAB_H = 14;
static const int CONTENT_Y = 18;
static const int CONTENT_H = SCREEN_H - CONTENT_Y;

// Radar picture area (matches the app pre-render size exactly).
static const int RADAR_W = 288;
static const int RADAR_H = 144;
static const int RADAR_X = (SCREEN_W - RADAR_W) / 2;
static const int RADAR_Y = 20;
static const int RADAR_FRAME_MS = 600;
static const uint32_t RADAR_FRAME_BYTES = 41528; // 22 header + 34 palette + 41472 pixels
static const int RADAR_MAX_FRAMES = 8;
static const uint32_t RADAR_FRAME_MAGIC = 0x31445242; // "BRD1" little endian

static const uint32_t STATE_INTERVAL_MS = 60000;

enum Tab { TAB_NOW = 0, TAB_RADAR = 1, TAB_HOURLY = 2, TAB_WEEKLY = 3, TAB_WIFI = 4, TAB_COUNT = 5 };
static const char *TAB_NAMES[TAB_COUNT] = {"NOW", "RADAR", "HOURLY", "WEEKLY", "WIFI"};

// ---------- Device config (NVS) ----------

struct DevConfig {
  char ssid[33];
  char pass[65];
  char host[64];
  uint16_t port;
  uint8_t bright;
};

static DevConfig g_cfg;

static void loadConfig() {
  memset(&g_cfg, 0, sizeof(g_cfg));
  g_cfg.port = 8765;
  g_cfg.bright = 255;
  Preferences p;
  if (!p.begin("bedside", true)) return;
  String s = p.getString("ssid", "");
  strncpy(g_cfg.ssid, s.c_str(), sizeof(g_cfg.ssid) - 1);
  s = p.getString("pass", "");
  strncpy(g_cfg.pass, s.c_str(), sizeof(g_cfg.pass) - 1);
  s = p.getString("host", "");
  strncpy(g_cfg.host, s.c_str(), sizeof(g_cfg.host) - 1);
  uint16_t port = p.getUShort("port", 8765);
  if (port == 0) port = 8765;
  g_cfg.port = port;
  uint8_t b = p.getUChar("bright", 255);
  if (b < 8) b = 8;
  g_cfg.bright = b;
  p.end();
}

static void saveConfig() {
  Preferences p;
  if (!p.begin("bedside", false)) return;
  p.putString("ssid", g_cfg.ssid);
  p.putString("pass", g_cfg.pass);
  p.putString("host", g_cfg.host);
  p.putUShort("port", g_cfg.port);
  p.putUChar("bright", g_cfg.bright);
  p.end();
}

// Clean the server host: allow "192.0.2.10", "192.0.2.10:8765" or
// "http://192.0.2.10". A port in the host text overrides the port field.
static void cleanHost(const char *in, char *host, size_t hostN, uint16_t &port) {
  char tmp[96];
  strncpy(tmp, in, sizeof(tmp) - 1);
  tmp[sizeof(tmp) - 1] = 0;
  char *s = tmp;
  if (strncmp(s, "http://", 7) == 0) s += 7;
  if (strncmp(s, "https://", 8) == 0) s += 8;
  // trim spaces
  while (*s == ' ') s++;
  char *slash = strchr(s, '/');
  if (slash) *slash = 0;
  char *colon = strrchr(s, ':');
  if (colon) {
    int p = atoi(colon + 1);
    if (p > 0 && p < 65536) port = (uint16_t)p;
    *colon = 0;
  }
  char *end = s + strlen(s);
  while (end > s && end[-1] == ' ') *--end = 0;
  strncpy(host, s, hostN - 1);
  host[hostN - 1] = 0;
}

// ---------- Shared state (guarded by g_lock) ----------

static SemaphoreHandle_t g_lock;

struct HourRow {
  char time[6];
  float temp;
  float feels;
  char condition[28];
  bool hasPop;
  float pop;
};

struct DayRow {
  char date[12];
  char weekday[6];
  float hi;
  float lo;
  char condition[28];
};

struct StateData {
  bool valid;
  uint32_t fetchedAtMs;
  char location[40];
  char unitTemp[8];
  char date[12];
  char time[8];
  char weekday[6];
  int64_t serverUnix;
  int32_t offsetSec;
  float temp;
  float feels;
  char condition[36];
  bool isDay;
  bool hasWind;
  float wind;
  char windDir[6];
  uint8_t hourCount;
  HourRow hours[24];
  uint8_t dayCount;
  DayRow days[7];
};

struct RadarMeta {
  bool ready;
  uint8_t count;
  uint32_t generated;
  int64_t times[RADAR_MAX_FRAMES];
  bool forecast[RADAR_MAX_FRAMES];
  uint16_t refreshSecs;
};

static StateData g_state;
static uint32_t g_stateVersion = 0;
static bool g_linkLost = true;

static RadarMeta g_radar;
static uint32_t g_radarVersion = 0;

// ---------- Web settings server / portal ----------

static WebServer g_server(80);
static DNSServer g_dns;
static bool g_portalMode = false;

// ---------- On-board WiFi setup (scan list + password keyboard) ----------

static const int WIFI_MAX_NETS = 12;
static const int WIFI_ROWS_PER_PAGE = 6;
static const int WIFI_KB_ROWS = 4;
static const int WIFI_KB_Y0 = 72;
static const int WIFI_KB_ROW_H = 36;
static const int WIFI_KB_KEY_H = 30;
static const int WIFI_KB_MARGIN = 5;
static const int WIFI_KB_SLOT_W = 30;
static const int WIFI_KB_GAP = 2;

enum ConnState : uint8_t { CONN_IDLE = 0, CONN_CONNECTING = 1, CONN_CONNECTED = 2, CONN_ERROR = 3 };
enum ConnError : uint8_t { ERR_NONE = 0, ERR_AUTH = 1, ERR_NOT_FOUND = 2, ERR_TIMEOUT = 3 };

struct WifiNet {
  char ssid[33];
  int8_t rssi;
  bool secured;
};

// Shared between the network task (scan / connect) and the UI task.
struct WifiShared {
  bool scanRequest;
  bool scanning;
  uint8_t netCount;
  WifiNet nets[WIFI_MAX_NETS];
  bool connectRequest;
  char reqSsid[33];
  char reqPass[65];
  uint8_t connState;
  uint8_t connError;
  char connSsid[33];
  char connIp[16];
  int8_t connRssi;
};

enum WifiView : uint8_t { WIFI_VIEW_LIST = 0, WIFI_VIEW_KEYBOARD = 1, WIFI_VIEW_RESULT = 2 };

static WifiShared g_wifi;
static uint32_t g_wifiVersion = 0;
static uint8_t g_wifiView = WIFI_VIEW_LIST;
static char g_pickSsid[33];
static char g_pw[66];
static uint8_t g_pwLen = 0;
static bool g_pwShow = false;
static bool g_kbShift = false;
static uint8_t g_kbPage = 0;
static int g_wifiPage = 0;
static uint32_t g_connOkMs = 0;
static bool g_touchCalibActive = false;
static bool g_touchTestActive = false;
static uint8_t g_touchTestStep = 0;
static uint8_t g_touchTestBadX = 0;
static uint8_t g_touchTestBadY = 0;
static bool g_touchTestDone = false;

// Touch check flag in NVS: shown once until the corner target is tapped (or skipped).
static bool loadTouchOk() {
  Preferences p;
  bool ok = false;
  if (p.begin("bedside", true)) {
    ok = p.getBool("touch_ok", false);
    p.end();
  }
  return ok;
}

static void saveTouchOk() {
  Preferences p;
  if (p.begin("bedside", false)) {
    p.putBool("touch_ok", true);
    p.end();
  }
}

// ---------- Display ----------

TFT_eSPI tft = TFT_eSPI();
static uint8_t g_bright = 255;
static int g_tab = TAB_NOW;
static int g_hourPage = 0;
static int g_frameIdx = 0;
static uint32_t g_lastFrameMs = 0;
static uint32_t g_seenStateVersion = 0;
static uint32_t g_seenRadarVersion = 0;
static bool g_seenValid = false;
static bool g_seenLinkLost = false;
static int32_t g_lastMinute = -1;
static bool g_touchDown = false;

static uint8_t g_frameLine[RADAR_W];
static uint16_t g_pixelLine[RADAR_W];

static void applyBrightness(uint8_t b) {
  if (b < 8) b = 8;
  g_bright = b;
  ledcWrite(PIN_BACKLIGHT, b);
}

static void printAt(int x, int y, const char *text, uint16_t color, int font, int maxChars) {
  char buf[48];
  int n = strlen(text);
  if (n > maxChars) n = maxChars;
  if (n > 47) n = 47;
  memcpy(buf, text, n);
  buf[n] = 0;
  tft.setTextDatum(TL_DATUM);
  tft.setTextFont(font);
  tft.setTextSize(1);
  tft.setTextColor(color, TFT_BLACK);
  tft.drawString(buf, x, y);
}

// ---------- Touch (XPT2046 bit-bang) ----------

static void touchBegin() {
  pinMode(PIN_T_CS, OUTPUT);
  digitalWrite(PIN_T_CS, HIGH);
  pinMode(PIN_T_CLK, OUTPUT);
  digitalWrite(PIN_T_CLK, LOW);
  pinMode(PIN_T_DIN, OUTPUT);
  digitalWrite(PIN_T_DIN, LOW);
  pinMode(PIN_T_DOUT, INPUT);
  pinMode(PIN_T_IRQ, INPUT);
}

static uint16_t xptTransfer(uint8_t cmd) {
  digitalWrite(PIN_T_CS, LOW);
  delayMicroseconds(2);
  for (int i = 7; i >= 0; i--) {
    digitalWrite(PIN_T_DIN, (cmd >> i) & 1);
    digitalWrite(PIN_T_CLK, HIGH);
    delayMicroseconds(2);
    digitalWrite(PIN_T_CLK, LOW);
    delayMicroseconds(2);
  }
  delayMicroseconds(2);
  uint16_t v = 0;
  for (int i = 15; i >= 0; i--) {
    digitalWrite(PIN_T_CLK, HIGH);
    delayMicroseconds(2);
    v = (v << 1) | (digitalRead(PIN_T_DOUT) ? 1 : 0);
    digitalWrite(PIN_T_CLK, LOW);
    delayMicroseconds(2);
  }
  digitalWrite(PIN_T_CS, HIGH);
  return v >> 3; // 12-bit sample
}

static bool touchReadRaw(uint16_t &x, uint16_t &y) {
  x = xptTransfer(0xD0); // X channel
  y = xptTransfer(0x90); // Y channel
  if (x < TOUCH_RAW_MIN || x > TOUCH_RAW_MAX) return false;
  if (y < TOUCH_RAW_MIN || y > TOUCH_RAW_MAX) return false;
  return true;
}

static int clampInt(int v, int lo, int hi) {
  if (v < lo) return lo;
  if (v > hi) return hi;
  return v;
}

// Map one raw touch point to screen pixels for screen rotation 0..3.
// rotation 0: portrait 240x320, 1: landscape 320x240 (ROTATION = 1),
// 2: portrait flipped, 3: landscape flipped.
static void touchMap(uint16_t rx, uint16_t ry, int rotation, int &sx, int &sy) {
  long span = (long)TOUCH_RAW_MAX - (long)TOUCH_RAW_MIN;
  int ax = (int)(((long)rx - (long)TOUCH_RAW_MIN) * (TOUCH_PANEL_W - 1) / span);
  int ay = (int)(((long)ry - (long)TOUCH_RAW_MIN) * (TOUCH_PANEL_H - 1) / span);
  int nx, ny;
  if (TOUCH_SWAP_XY) {
    nx = ay * (TOUCH_PANEL_W - 1) / (TOUCH_PANEL_H - 1);
    ny = ax * (TOUCH_PANEL_H - 1) / (TOUCH_PANEL_W - 1);
  } else {
    nx = ax;
    ny = ay;
  }
  nx = clampInt(nx, 0, TOUCH_PANEL_W - 1);
  ny = clampInt(ny, 0, TOUCH_PANEL_H - 1);
  if (TOUCH_INVERT_X) nx = TOUCH_PANEL_W - 1 - nx;
  if (TOUCH_INVERT_Y) ny = TOUCH_PANEL_H - 1 - ny;
  rotation &= 3;
  if (rotation == 0) {
    sx = nx;
    sy = ny;
  } else if (rotation == 1) {
    sx = (TOUCH_PANEL_H - 1) - ny;
    sy = nx;
  } else if (rotation == 2) {
    sx = (TOUCH_PANEL_W - 1) - nx;
    sy = (TOUCH_PANEL_H - 1) - ny;
  } else {
    sx = ny;
    sy = (TOUCH_PANEL_W - 1) - nx;
  }
}

// ---------- Small fixed-buffer JSON reader ----------

struct JParser {
  const char *p;
  const char *end;

  void ws() {
    while (p < end && (*p == ' ' || *p == '\n' || *p == '\r' || *p == '\t')) p++;
  }
  bool chr(char c) {
    ws();
    if (p < end && *p == c) {
      p++;
      return true;
    }
    return false;
  }
  bool str(char *out, size_t n) {
    ws();
    if (p >= end || *p != '"') return false;
    p++;
    size_t i = 0;
    while (p < end && *p != '"') {
      char c = *p++;
      if (c == '\\' && p < end) {
        char e = *p++;
        if (e == 'n') c = '\n';
        else if (e == 't') c = '\t';
        else if (e == 'r') c = '\r';
        else if (e == 'u') {
          for (int k = 0; k < 4 && p < end; k++) p++;
          c = '?';
        } else c = e;
      }
      if (out && n > 0 && i + 1 < n) out[i++] = c;
    }
    if (p < end && *p == '"') p++;
    if (out && n > 0) out[i] = 0;
    return true;
  }
  bool num(double &v) {
    ws();
    char tmp[32];
    size_t i = 0;
    while (p < end && i < 31) {
      char c = *p;
      if ((c >= '0' && c <= '9') || c == '-' || c == '+' || c == '.' || c == 'e' || c == 'E') {
        tmp[i++] = c;
        p++;
      } else break;
    }
    tmp[i] = 0;
    if (i == 0) return false;
    v = strtod(tmp, NULL);
    return true;
  }
  bool literal() {
    ws();
    const char *s = p;
    while (p < end && ((*p >= 'a' && *p <= 'z') || (*p >= 'A' && *p <= 'Z'))) p++;
    return p > s;
  }
  bool skipValue(int depth = 0) {
    if (depth > 10) return false;
    ws();
    if (p >= end) return false;
    char c = *p;
    if (c == '"') return str(NULL, 0);
    if (c == '{') {
      p++;
      ws();
      if (p < end && *p == '}') {
        p++;
        return true;
      }
      while (p < end) {
        if (!str(NULL, 0)) return false;
        if (!chr(':')) return false;
        if (!skipValue(depth + 1)) return false;
        if (chr(',')) continue;
        return chr('}');
      }
      return false;
    }
    if (c == '[') {
      p++;
      ws();
      if (p < end && *p == ']') {
        p++;
        return true;
      }
      while (p < end) {
        if (!skipValue(depth + 1)) return false;
        if (chr(',')) continue;
        return chr(']');
      }
      return false;
    }
    if (c == 't' || c == 'f' || c == 'n') return literal();
    double d;
    return num(d);
  }
};

static float toF(float v) { return isfinite(v) ? v : 0.0f; }

static bool parseCurrent(JParser &j, StateData &s) {
  if (!j.chr('{')) return false;
  j.ws();
  if (j.chr('}')) return true;
  while (j.p < j.end) {
    char key[24];
    if (!j.str(key, sizeof(key))) return false;
    if (!j.chr(':')) return false;
    double d;
    if (strcmp(key, "temp") == 0) {
      if (!j.num(d)) return false;
      s.temp = toF((float)d);
    } else if (strcmp(key, "feels") == 0) {
      if (!j.num(d)) return false;
      s.feels = toF((float)d);
    } else if (strcmp(key, "condition") == 0) {
      if (!j.str(s.condition, sizeof(s.condition))) return false;
    } else if (strcmp(key, "is_day") == 0) {
      s.isDay = j.literal();
    } else if (strcmp(key, "wind") == 0) {
      if (!j.num(d)) return false;
      s.wind = toF((float)d);
      s.hasWind = true;
    } else if (strcmp(key, "wind_dir") == 0) {
      if (!j.str(s.windDir, sizeof(s.windDir))) return false;
    } else {
      if (!j.skipValue(1)) return false;
    }
    if (j.chr(',')) continue;
    return j.chr('}');
  }
  return false;
}

static bool parseTimeObj(JParser &j, StateData &s) {
  if (!j.chr('{')) return false;
  j.ws();
  if (j.chr('}')) return true;
  while (j.p < j.end) {
    char key[24];
    if (!j.str(key, sizeof(key))) return false;
    if (!j.chr(':')) return false;
    double d;
    if (strcmp(key, "unix") == 0) {
      if (!j.num(d)) return false;
      s.serverUnix = (int64_t)d;
    } else if (strcmp(key, "utc_offset_seconds") == 0) {
      if (!j.num(d)) return false;
      s.offsetSec = (int32_t)d;
    } else if (strcmp(key, "date") == 0) {
      if (!j.str(s.date, sizeof(s.date))) return false;
    } else if (strcmp(key, "time") == 0) {
      if (!j.str(s.time, sizeof(s.time))) return false;
    } else if (strcmp(key, "weekday") == 0) {
      if (!j.str(s.weekday, sizeof(s.weekday))) return false;
    } else {
      if (!j.skipValue(1)) return false;
    }
    if (j.chr(',')) continue;
    return j.chr('}');
  }
  return false;
}

static bool parseUnits(JParser &j, StateData &s) {
  if (!j.chr('{')) return false;
  j.ws();
  if (j.chr('}')) return true;
  while (j.p < j.end) {
    char key[24];
    if (!j.str(key, sizeof(key))) return false;
    if (!j.chr(':')) return false;
    if (strcmp(key, "temp") == 0) {
      if (!j.str(s.unitTemp, sizeof(s.unitTemp))) return false;
      // Keep just the unit letter (C or F) for drawing beside the degrees.
      size_t n = strlen(s.unitTemp);
      if (n >= 1) {
        char u = s.unitTemp[n - 1];
        s.unitTemp[0] = u;
        s.unitTemp[1] = 0;
      }
    } else {
      if (!j.skipValue(1)) return false;
    }
    if (j.chr(',')) continue;
    return j.chr('}');
  }
  return false;
}

static bool parseHourRow(JParser &j, HourRow &h) {
  if (!j.chr('{')) return false;
  memset(&h, 0, sizeof(h));
  j.ws();
  if (j.chr('}')) return true;
  while (j.p < j.end) {
    char key[24];
    if (!j.str(key, sizeof(key))) return false;
    if (!j.chr(':')) return false;
    double d;
    if (strcmp(key, "time") == 0) {
      if (!j.str(h.time, sizeof(h.time))) return false;
    } else if (strcmp(key, "temp") == 0) {
      if (!j.num(d)) return false;
      h.temp = toF((float)d);
    } else if (strcmp(key, "feels") == 0) {
      if (!j.num(d)) return false;
      h.feels = toF((float)d);
    } else if (strcmp(key, "condition") == 0) {
      if (!j.str(h.condition, sizeof(h.condition))) return false;
    } else if (strcmp(key, "pop") == 0) {
      if (!j.num(d)) return false;
      h.pop = toF((float)d);
      h.hasPop = true;
    } else {
      if (!j.skipValue(1)) return false;
    }
    if (j.chr(',')) continue;
    return j.chr('}');
  }
  return false;
}

static bool parseHourly(JParser &j, StateData &s) {
  if (!j.chr('[')) return false;
  s.hourCount = 0;
  j.ws();
  if (j.chr(']')) return true;
  while (j.p < j.end) {
    if (s.hourCount < 24) {
      HourRow h;
      if (!parseHourRow(j, h)) return false;
      s.hours[s.hourCount++] = h;
    } else {
      if (!j.skipValue(1)) return false;
    }
    if (j.chr(',')) continue;
    return j.chr(']');
  }
  return false;
}

static bool parseDayRow(JParser &j, DayRow &d0) {
  if (!j.chr('{')) return false;
  memset(&d0, 0, sizeof(d0));
  j.ws();
  if (j.chr('}')) return true;
  while (j.p < j.end) {
    char key[24];
    if (!j.str(key, sizeof(key))) return false;
    if (!j.chr(':')) return false;
    double d;
    if (strcmp(key, "date") == 0) {
      if (!j.str(d0.date, sizeof(d0.date))) return false;
    } else if (strcmp(key, "weekday") == 0) {
      if (!j.str(d0.weekday, sizeof(d0.weekday))) return false;
    } else if (strcmp(key, "hi") == 0) {
      if (!j.num(d)) return false;
      d0.hi = toF((float)d);
    } else if (strcmp(key, "lo") == 0) {
      if (!j.num(d)) return false;
      d0.lo = toF((float)d);
    } else if (strcmp(key, "condition") == 0) {
      if (!j.str(d0.condition, sizeof(d0.condition))) return false;
    } else {
      if (!j.skipValue(1)) return false;
    }
    if (j.chr(',')) continue;
    return j.chr('}');
  }
  return false;
}

static bool parseDaily(JParser &j, StateData &s) {
  if (!j.chr('[')) return false;
  s.dayCount = 0;
  j.ws();
  if (j.chr(']')) return true;
  while (j.p < j.end) {
    if (s.dayCount < 7) {
      DayRow d;
      if (!parseDayRow(j, d)) return false;
      s.days[s.dayCount++] = d;
    } else {
      if (!j.skipValue(1)) return false;
    }
    if (j.chr(',')) continue;
    return j.chr(']');
  }
  return false;
}

// Parse /api/state into s. Missing optional keys stay at zero/empty.
static bool parseState(const char *buf, size_t len, StateData &s) {
  memset(&s, 0, sizeof(s));
  JParser j{buf, buf + len};
  if (!j.chr('{')) return false;
  j.ws();
  if (j.chr('}')) return true;
  while (j.p < j.end) {
    char key[24];
    if (!j.str(key, sizeof(key))) return false;
    if (!j.chr(':')) return false;
    bool ok = true;
    if (strcmp(key, "location") == 0) ok = j.str(s.location, sizeof(s.location));
    else if (strcmp(key, "time") == 0) ok = parseTimeObj(j, s);
    else if (strcmp(key, "units") == 0) ok = parseUnits(j, s);
    else if (strcmp(key, "current") == 0) ok = parseCurrent(j, s);
    else if (strcmp(key, "hourly") == 0) ok = parseHourly(j, s);
    else if (strcmp(key, "daily") == 0) ok = parseDaily(j, s);
    else ok = j.skipValue(1);
    if (!ok) return false;
    if (j.chr(',')) continue;
    if (j.chr('}')) break;
    return false;
  }
  if (s.unitTemp[0] == 0) {
    s.unitTemp[0] = 'C';
    s.unitTemp[1] = 0;
  }
  s.valid = true;
  return true;
}

static bool parseRadarMeta(const char *buf, size_t len, RadarMeta &r) {
  memset(&r, 0, sizeof(r));
  JParser j{buf, buf + len};
  if (!j.chr('{')) return false;
  j.ws();
  if (j.chr('}')) return true;
  while (j.p < j.end) {
    char key[24];
    if (!j.str(key, sizeof(key))) return false;
    if (!j.chr(':')) return false;
    double d;
    bool ok = true;
    if (strcmp(key, "frame_count") == 0) {
      ok = j.num(d);
      if (ok) r.count = (uint8_t)constrain((int)d, 0, RADAR_MAX_FRAMES);
    } else if (strcmp(key, "generated") == 0) {
      ok = j.num(d);
      if (ok) r.generated = (uint32_t)d;
    } else if (strcmp(key, "refresh_secs") == 0) {
      ok = j.num(d);
      if (ok) r.refreshSecs = (uint16_t)constrain((int)d, 0, 3600);
    } else if (strcmp(key, "frames") == 0) {
      if (!j.chr('[')) return false;
      int n = 0;
      j.ws();
      if (!j.chr(']')) {
        while (j.p < j.end) {
          if (!j.chr('{')) return false;
          int idx = n;
          int64_t ft = 0;
          bool fc = false;
          j.ws();
          if (!j.chr('}')) {
            while (j.p < j.end) {
              char k2[16];
              if (!j.str(k2, sizeof(k2))) return false;
              if (!j.chr(':')) return false;
              double v;
              if (strcmp(k2, "index") == 0) {
                if (!j.num(v)) return false;
                idx = (int)v;
              } else if (strcmp(k2, "time") == 0) {
                if (!j.num(v)) return false;
                ft = (int64_t)v;
              } else if (strcmp(k2, "forecast") == 0) {
                fc = j.literal();
              } else {
                if (!j.skipValue(1)) return false;
              }
              if (j.chr(',')) continue;
              if (j.chr('}')) break;
              return false;
            }
          }
          if (idx >= 0 && idx < RADAR_MAX_FRAMES) {
            r.times[idx] = ft;
            r.forecast[idx] = fc;
          }
          n++;
          if (j.chr(',')) continue;
          if (!j.chr(']')) return false;
          break;
        }
      }
    } else {
      ok = j.skipValue(1);
    }
    if (!ok) return false;
    if (j.chr(',')) continue;
    if (j.chr('}')) break;
    return false;
  }
  return true;
}

// ---------- Minimal HTTP client over WiFiClient (no TLS) ----------

static bool readHttpHead(WiFiClient &c, int &status, long &contentLength, uint32_t timeoutMs = 8000) {
  contentLength = -1;
  status = 0;
  char line[200];
  int li = 0;
  bool first = true;
  uint32_t start = millis();
  while (millis() - start < timeoutMs) {
    while (c.available()) {
      char ch = (char)c.read();
      if (ch == '\n') {
        line[li] = 0;
        if (li > 0 && line[li - 1] == '\r') {
          li--;
          line[li] = 0;
        }
        if (first) {
          // "HTTP/1.1 200 OK"
          const char *sp = strchr(line, ' ');
          status = sp ? atoi(sp + 1) : 0;
          first = false;
        } else if (li == 0) {
          return status > 0;
        } else {
          // header "Content-Length: N"
          for (int i = 0; line[i]; i++) {
            if (line[i] >= 'A' && line[i] <= 'Z') line[i] = line[i] - 'A' + 'a';
          }
          if (strncmp(line, "content-length:", 15) == 0) {
            contentLength = atol(line + 15);
          }
        }
        li = 0;
      } else if (li < (int)sizeof(line) - 1) {
        line[li++] = ch;
      }
    }
    delay(2);
  }
  return false;
}

static const char *g_httpErr = "";

// GET path from the configured server. Body goes into buf (max maxLen bytes).
static bool httpGetToBuf(const char *host, uint16_t port, const char *path, char *buf, size_t maxLen, size_t &outLen, uint32_t timeoutMs = 8000) {
  outLen = 0;
  WiFiClient c;
  if (!c.connect(host, port, timeoutMs > 5000 ? 5000 : (int32_t)timeoutMs)) {
    g_httpErr = "connect failed";
    return false;
  }
  // Send the request in one write so it reaches the server as one piece.
  char req[160];
  int rl = snprintf(req, sizeof(req), "GET %s HTTP/1.1\r\nHost: %s:%u\r\nConnection: close\r\n\r\n",
                    path, host, (unsigned)port);
  if (rl <= 0 || rl >= (int)sizeof(req)) {
    c.stop();
    g_httpErr = "request too long";
    return false;
  }
  c.write((const uint8_t *)req, (size_t)rl);
  int status = 0;
  long clen = -1;
  if (!readHttpHead(c, status, clen, timeoutMs)) {
    c.stop();
    g_httpErr = "no http head";
    return false;
  }
  if (status != 200) {
    c.stop();
    g_httpErr = "http status not 200";
    return false;
  }
  size_t want = maxLen - 1;
  if (clen >= 0 && (size_t)clen < want) want = (size_t)clen;
  size_t got = 0;
  uint32_t start = millis();
  while (got < want && millis() - start < timeoutMs) {
    int avail = c.available();
    if (avail > 0) {
      int n = c.read((uint8_t *)buf + got, want - got);
      if (n > 0) {
        got += n;
        start = millis();
      }
    } else if (!c.connected()) {
      break;
    } else {
      delay(2);
    }
  }
  c.stop();
  if (clen >= 0 && got != want) {
    g_httpErr = "short body";
    return false;
  }
  buf[got] = 0;
  outLen = got;
  if (got == 0) g_httpErr = "empty body";
  return got > 0;
}

// Download one radar frame straight into a LittleFS temp file, row data
// never held in RAM. Returns true only when all 41528 bytes checked out.
static bool downloadFrame(const char *host, uint16_t port, int idx, const char *tmpPath) {
  WiFiClient c;
  if (!c.connect(host, port, 5000)) return false;
  char path[40];
  snprintf(path, sizeof(path), "/api/radar/frame/%d", idx);
  char req[160];
  int rl = snprintf(req, sizeof(req), "GET %s HTTP/1.1\r\nHost: %s:%u\r\nConnection: close\r\n\r\n",
                    path, host, (unsigned)port);
  if (rl <= 0 || rl >= (int)sizeof(req)) {
    c.stop();
    return false;
  }
  c.write((const uint8_t *)req, (size_t)rl);
  int status = 0;
  long clen = -1;
  if (!readHttpHead(c, status, clen)) {
    c.stop();
    return false;
  }
  if (status != 200 || clen != (long)RADAR_FRAME_BYTES) {
    c.stop();
    return false;
  }
  File f = LittleFS.open(tmpPath, "w");
  if (!f) {
    c.stop();
    return false;
  }
  uint8_t chunk[512];
  uint32_t total = 0;
  bool ok = true;
  uint32_t start = millis();
  while (total < RADAR_FRAME_BYTES && millis() - start < 20000) {
    int avail = c.available();
    if (avail > 0) {
      size_t want = sizeof(chunk);
      if (want > RADAR_FRAME_BYTES - total) want = RADAR_FRAME_BYTES - total;
      int n = c.read(chunk, want);
      if (n <= 0) continue;
      // Check the header in the first chunk.
      if (total == 0) {
        if (n < 56) {
          ok = false;
          break;
        }
        uint32_t magic = (uint32_t)chunk[0] | ((uint32_t)chunk[1] << 8) | ((uint32_t)chunk[2] << 16) | ((uint32_t)chunk[3] << 24);
        uint16_t w = (uint16_t)chunk[6] | ((uint16_t)chunk[7] << 8);
        uint16_t h = (uint16_t)chunk[8] | ((uint16_t)chunk[9] << 8);
        if (magic != RADAR_FRAME_MAGIC || chunk[4] != 1 || chunk[5] != 1 || w != RADAR_W || h != RADAR_H) {
          ok = false;
          break;
        }
      }
      if (f.write(chunk, n) != (size_t)n) {
        ok = false;
        break;
      }
      total += n;
      start = millis();
    } else if (!c.connected()) {
      break;
    } else {
      delay(2);
    }
  }
  c.stop();
  f.close();
  if (!ok || total != RADAR_FRAME_BYTES) {
    LittleFS.remove(tmpPath);
    return false;
  }
  return true;
}

// ---------- Server discovery (network task only) ----------

static char g_probeBuf[600];

// A state reply is accepted only when it carries the expected version key.
static bool stateLooksValid(const char *buf, size_t len) {
  static const char key[] = "\"version\"";
  const size_t klen = sizeof(key) - 1;
  for (size_t i = 0; i + klen < len; i++) {
    if (memcmp(buf + i, key, klen) != 0) continue;
    size_t k = i + klen;
    while (k < len && (buf[k] == ' ' || buf[k] == '\t' || buf[k] == '\r' || buf[k] == '\n')) k++;
    if (k >= len || buf[k] != ':') continue;
    k++;
    while (k < len && (buf[k] == ' ' || buf[k] == '\t' || buf[k] == '\r' || buf[k] == '\n')) k++;
    return k < len && buf[k] == '1';
  }
  return false;
}

static bool probeServer(const char *host, uint16_t port, uint32_t timeoutMs) {
  size_t len = 0;
  if (!httpGetToBuf(host, port, "/api/state", g_probeBuf, sizeof(g_probeBuf), len, timeoutMs)) {
    Serial.printf("discovery: probe %s:%u failed (%s)\n", host, (unsigned)port, g_httpErr);
    return false;
  }
  if (!stateLooksValid(g_probeBuf, len)) {
    Serial.printf("discovery: probe %s:%u bad state reply\n", host, (unsigned)port);
    return false;
  }
  return true;
}

static void setFoundServer(const char *host, uint16_t port, const char *how) {
  xSemaphoreTake(g_lock, portMAX_DELAY);
  strncpy(g_cfg.host, host, sizeof(g_cfg.host) - 1);
  g_cfg.host[sizeof(g_cfg.host) - 1] = 0;
  g_cfg.port = port;
  xSemaphoreGive(g_lock);
  saveConfig();
  Serial.print("discovery: found ");
  Serial.print(host);
  Serial.print(":");
  Serial.print(port);
  Serial.print(" via ");
  Serial.println(how);
}

// Find the weather app: saved address first, then mDNS, then a /24 scan.
static bool attemptDiscover() {
  char host[64];
  uint16_t port;
  xSemaphoreTake(g_lock, portMAX_DELAY);
  strncpy(host, g_cfg.host, sizeof(host) - 1);
  host[sizeof(host) - 1] = 0;
  port = g_cfg.port;
  xSemaphoreGive(g_lock);

  // a. Saved address from NVS, if it still answers within 4 s.
  if (host[0] != 0 && probeServer(host, port, 4000)) {
    Serial.print("discovery: saved " );
    Serial.print(host);
    Serial.print(":");
    Serial.print(port);
    Serial.println(" ok");
    return true;
  }

  // b. mDNS browse for _weather-tui._tcp.
  int n = MDNS.queryService("weather-tui", "tcp");
  Serial.print("discovery: mDNS replies ");
  Serial.println(n);
  for (int i = 0; i < n; i++) {
    IPAddress ip = MDNS.address(i);
    uint16_t p = MDNS.port(i);
    if (p == 0) p = 8765;
    if (ip[0] == 0) continue;
    char ipStr[20];
    snprintf(ipStr, sizeof(ipStr), "%u.%u.%u.%u", ip[0], ip[1], ip[2], ip[3]);
    Serial.print("discovery: mDNS candidate ");
    Serial.print(ipStr);
    Serial.print(":");
    Serial.println(p);
    // Probe each candidate with a longer timeout: WiFi round trips can be slow.
    if (probeServer(ipStr, p, 5000)) {
      setFoundServer(ipStr, p, "mDNS");
      return true;
    }
  }

  // b2. mDNS host name weather-tui.local as a second chance.
  IPAddress mh = MDNS.queryHost("weather-tui");
  if (mh[0] != 0) {
    char mhStr[20];
    snprintf(mhStr, sizeof(mhStr), "%u.%u.%u.%u", mh[0], mh[1], mh[2], mh[3]);
    uint16_t hp = port ? port : 8765;
    Serial.print("discovery: mDNS host weather-tui.local -> ");
    Serial.println(mhStr);
    if (probeServer(mhStr, hp, 5000)) {
      setFoundServer(mhStr, hp, "mDNS host");
      return true;
    }
  }

  // c. Subnet scan of the board's own /24 on the serve port. Longer connect
  // timeout (WiFi is slow), bounded total time so the task stays responsive.
  IPAddress me = WiFi.localIP();
  if (me[0] == 0) return false;
  uint16_t scanPort = port ? port : 8765;
  Serial.print("discovery: scanning /24 port ");
  Serial.println(scanPort);
  uint32_t scanStart = millis();
  for (int h = 1; h < 255; h++) {
    if (h == me[3]) continue;
    if (millis() - scanStart > 15000) {
      Serial.println("discovery: scan time budget reached");
      break;
    }
    IPAddress ip(me[0], me[1], me[2], h);
    WiFiClient c;
    if (!c.connect(ip, scanPort, 150)) continue;
    c.stop();
    char ipStr[20];
    snprintf(ipStr, sizeof(ipStr), "%u.%u.%u.%u", ip[0], ip[1], ip[2], ip[3]);
    if (probeServer(ipStr, scanPort, 5000)) {
      setFoundServer(ipStr, scanPort, "subnet scan");
      return true;
    }
  }
  Serial.println("discovery: no server found, retry in 30 s");
  return false;
}

// ---------- WiFi scan and connect worker (network task only) ----------

static void requestScan() {
  xSemaphoreTake(g_lock, portMAX_DELAY);
  g_wifi.scanRequest = true;
  g_wifi.scanning = true;
  g_wifiVersion++;
  xSemaphoreGive(g_lock);
}

static void doScan() {
  int n = WiFi.scanNetworks(false, true);
  WifiNet found[WIFI_MAX_NETS];
  int count = 0;
  for (int i = 0; i < n; i++) {
    String name = WiFi.SSID(i);
    if (name.length() == 0 || name.length() > 32) continue;
    int8_t rssi = (int8_t)WiFi.RSSI(i);
    bool sec = WiFi.encryptionType(i) != WIFI_AUTH_OPEN;
    int at = -1;
    for (int k = 0; k < count; k++) {
      if (strcmp(found[k].ssid, name.c_str()) == 0) {
        at = k;
        break;
      }
    }
    if (at >= 0) {
      if (rssi > found[at].rssi) {
        found[at].rssi = rssi;
        found[at].secured = sec;
      }
      continue;
    }
    int slot = -1;
    if (count < WIFI_MAX_NETS) slot = count++;
    else {
      int weak = 0;
      for (int k = 1; k < count; k++) if (found[k].rssi < found[weak].rssi) weak = k;
      if (rssi > found[weak].rssi) slot = weak;
    }
    if (slot >= 0) {
      memset(&found[slot], 0, sizeof(WifiNet));
      strncpy(found[slot].ssid, name.c_str(), 32);
      found[slot].rssi = rssi;
      found[slot].secured = sec;
    }
  }
  WiFi.scanDelete();
  // Strongest first (insertion sort).
  for (int i = 1; i < count; i++) {
    WifiNet key = found[i];
    int j = i - 1;
    while (j >= 0 && found[j].rssi < key.rssi) {
      found[j + 1] = found[j];
      j--;
    }
    found[j + 1] = key;
  }
  xSemaphoreTake(g_lock, portMAX_DELAY);
  g_wifi.netCount = (uint8_t)count;
  memcpy(g_wifi.nets, found, sizeof(found));
  g_wifi.scanning = false;
  g_wifiVersion++;
  xSemaphoreGive(g_lock);
  Serial.printf("wifi scan: %d networks\n", count);
}

static void doConnect() {
  char ssid[33];
  char pass[65];
  xSemaphoreTake(g_lock, portMAX_DELAY);
  strncpy(ssid, g_wifi.reqSsid, 32);
  ssid[32] = 0;
  strncpy(pass, g_wifi.reqPass, 64);
  pass[64] = 0;
  g_wifi.connectRequest = false;
  g_wifi.connState = CONN_CONNECTING;
  g_wifi.connError = ERR_NONE;
  strncpy(g_wifi.connSsid, ssid, 32);
  g_wifi.connSsid[32] = 0;
  g_wifi.connIp[0] = 0;
  g_wifi.connRssi = 0;
  g_wifiVersion++;
  bool portal = g_portalMode;
  xSemaphoreGive(g_lock);

  Serial.print("wifi connect: ");
  Serial.println(ssid);
  WiFi.mode(portal ? WIFI_AP_STA : WIFI_STA);
  WiFi.setSleep(false);
  WiFi.disconnect(false, false);
  delay(150);
  WiFi.begin(ssid, pass);
  uint32_t start = millis();
  wl_status_t st = WiFi.status();
  while (millis() - start < 15000) {
    st = WiFi.status();
    if (st == WL_CONNECTED || st == WL_CONNECT_FAILED || st == WL_NO_SSID_AVAIL) break;
    delay(200);
  }
  if (st == WL_CONNECTED) {
    IPAddress ip = WiFi.localIP();
    char ipStr[16];
    snprintf(ipStr, sizeof(ipStr), "%u.%u.%u.%u", ip[0], ip[1], ip[2], ip[3]);
    xSemaphoreTake(g_lock, portMAX_DELAY);
    g_wifi.connState = CONN_CONNECTED;
    g_wifi.connError = ERR_NONE;
    strncpy(g_wifi.connIp, ipStr, sizeof(g_wifi.connIp) - 1);
    g_wifi.connIp[sizeof(g_wifi.connIp) - 1] = 0;
    g_wifi.connRssi = (int8_t)WiFi.RSSI();
    g_wifiVersion++;
    xSemaphoreGive(g_lock);
    Serial.print("wifi connected, IP ");
    Serial.println(ipStr);
    if (portal) {
      g_dns.stop();
      WiFi.softAPdisconnect(true);
      WiFi.mode(WIFI_STA);
      g_portalMode = false;
      if (MDNS.begin("bedside")) Serial.println("mDNS started (host bedside.local)");
    }
  } else {
    uint8_t err = ERR_TIMEOUT;
    if (st == WL_NO_SSID_AVAIL) err = ERR_NOT_FOUND;
    else if (st == WL_CONNECT_FAILED) err = ERR_AUTH;
    xSemaphoreTake(g_lock, portMAX_DELAY);
    g_wifi.connState = CONN_ERROR;
    g_wifi.connError = err;
    g_wifiVersion++;
    xSemaphoreGive(g_lock);
    Serial.printf("wifi connect failed (status %d, error %u)\n", (int)st, err);
  }
}

static void wifiServiceRequests() {
  bool scan = false, connect = false;
  xSemaphoreTake(g_lock, portMAX_DELAY);
  if (g_wifi.scanRequest) {
    scan = true;
    g_wifi.scanRequest = false;
  }
  if (g_wifi.connectRequest) connect = true;
  xSemaphoreGive(g_lock);
  if (scan) doScan();
  if (connect) doConnect();
}

// ---------- Network worker (own task, core 0) ----------

static char g_stateBuf[8192];
static char g_radarBuf[2048];

static void fetchStateOnce(const char *host, uint16_t port) {
  size_t len = 0;
  bool ok = httpGetToBuf(host, port, "/api/state", g_stateBuf, sizeof(g_stateBuf), len);
  StateData tmp;
  if (ok) ok = parseState(g_stateBuf, len, tmp);
  xSemaphoreTake(g_lock, portMAX_DELAY);
  if (ok) {
    tmp.fetchedAtMs = millis();
    g_state = tmp;
    g_linkLost = false;
  } else {
    g_linkLost = true;
  }
  g_stateVersion++;
  xSemaphoreGive(g_lock);
  if (ok) Serial.println("state ok");
  else Serial.println("state failed");
}

static bool radarFilesMatch(uint8_t count) {
  if (count == 0 || count > RADAR_MAX_FRAMES) return false;
  for (uint8_t i = 0; i < count; i++) {
    char path[16];
    snprintf(path, sizeof(path), "/r%u.bin", i);
    if (!LittleFS.exists(path)) return false;
  }
  return true;
}

static void fetchRadarOnce(const char *host, uint16_t port, uint16_t &nextCheckMs) {
  size_t len = 0;
  if (!httpGetToBuf(host, port, "/api/radar", g_radarBuf, sizeof(g_radarBuf), len)) {
    Serial.println("radar index failed");
    nextCheckMs = 15000;
    return;
  }
  RadarMeta meta;
  if (!parseRadarMeta(g_radarBuf, len, meta)) {
    Serial.println("radar index parse failed");
    nextCheckMs = 15000;
    return;
  }
  int refresh = meta.refreshSecs > 0 ? meta.refreshSecs : 60;
  nextCheckMs = (uint16_t)constrain(refresh / 2, 30, 120);

  // Same generated stamp and count: nothing new, keep the cached frames.
  xSemaphoreTake(g_lock, portMAX_DELAY);
  bool same = g_radar.ready && g_radar.count == meta.count && g_radar.generated == meta.generated && radarFilesMatch(meta.count);
  xSemaphoreGive(g_lock);
  if (same || meta.count == 0) return;

  // Download every frame to temp files first; swap only when all succeed.
  for (uint8_t i = 0; i < meta.count; i++) {
    char tmp[16];
    snprintf(tmp, sizeof(tmp), "/t%u.bin", i);
    if (!downloadFrame(host, port, i, tmp)) {
      Serial.printf("radar frame %u failed\n", i);
      for (uint8_t k = 0; k <= i; k++) {
        char p[16];
        snprintf(p, sizeof(p), "/t%u.bin", k);
        LittleFS.remove(p);
      }
      nextCheckMs = 10;
      return;
    }
  }
  xSemaphoreTake(g_lock, portMAX_DELAY);
  for (uint8_t i = 0; i < RADAR_MAX_FRAMES; i++) {
    char tmp[16], dst[16];
    snprintf(tmp, sizeof(tmp), "/t%u.bin", i);
    snprintf(dst, sizeof(dst), "/r%u.bin", i);
    LittleFS.remove(dst);
    if (i < meta.count) LittleFS.rename(tmp, dst);
    else LittleFS.remove(tmp);
  }
  meta.ready = true;
  g_radar = meta;
  g_radarVersion++;
  xSemaphoreGive(g_lock);
  Serial.printf("radar ok: %u frames, generated %u\n", meta.count, meta.generated);
}

static void networkTask(void *arg) {
  (void)arg;
  WiFi.setSleep(false); // lower round-trip time for probes, scans and fetches
  uint32_t stateDue = 0;
  uint32_t radarDue = 0;
  uint32_t discoverDue = 0;
  uint16_t radarGapSec = 2;
  uint32_t stateBackoff = 0;
  uint32_t radarBackoff = 0;
  for (;;) {
    wifiServiceRequests();
    uint32_t now = millis();
    char host[64];
    uint16_t port;
    xSemaphoreTake(g_lock, portMAX_DELAY);
    strncpy(host, g_cfg.host, sizeof(host) - 1);
    host[sizeof(host) - 1] = 0;
    port = g_cfg.port;
    xSemaphoreGive(g_lock);

    if (WiFi.status() != WL_CONNECTED) {
      xSemaphoreTake(g_lock, portMAX_DELAY);
      if (!g_linkLost) {
        g_linkLost = true;
        g_stateVersion++;
      }
      xSemaphoreGive(g_lock);
      vTaskDelay(500 / portTICK_PERIOD_MS);
      continue;
    }

    // No saved address (or it stopped answering): discover, retry every 30 s.
    if (host[0] == 0) {
      if ((int32_t)(now - discoverDue) >= 0) {
        discoverDue = millis() + 30000;
        if (attemptDiscover()) stateDue = 0;
      }
      vTaskDelay(200 / portTICK_PERIOD_MS);
      continue;
    }

    if ((int32_t)(now - stateDue) >= 0) {
      fetchStateOnce(host, port);
      // Retry failed fetches with backoff, capped at 60 s.
      xSemaphoreTake(g_lock, portMAX_DELAY);
      bool lost = g_linkLost;
      xSemaphoreGive(g_lock);
      if (lost) {
        if (stateBackoff < 60000) stateBackoff = stateBackoff ? stateBackoff * 2 : 5000;
        // Saved address failed: try saved / mDNS / scan again, at most every 30 s.
        if ((int32_t)(millis() - discoverDue) >= 0) {
          discoverDue = millis() + 30000;
          if (attemptDiscover()) {
            stateDue = 0;
            stateBackoff = 0;
            xSemaphoreTake(g_lock, portMAX_DELAY);
            strncpy(host, g_cfg.host, sizeof(host) - 1);
            host[sizeof(host) - 1] = 0;
            port = g_cfg.port;
            xSemaphoreGive(g_lock);
          }
        }
      } else {
        stateBackoff = 0;
      }
      uint32_t wait = STATE_INTERVAL_MS;
      if (lost && stateBackoff < wait) wait = stateBackoff;
      stateDue = millis() + wait;
    }
    if ((int32_t)(now - radarDue) >= 0) {
      uint16_t gap = 15;
      fetchRadarOnce(host, port, gap);
      radarGapSec = gap;
      xSemaphoreTake(g_lock, portMAX_DELAY);
      bool ready = g_radar.ready;
      xSemaphoreGive(g_lock);
      if (gap <= 10) {
        if (radarBackoff < 60000) radarBackoff = radarBackoff ? radarBackoff * 2 : 5000;
      } else if (ready) {
        radarBackoff = 0;
      }
      uint32_t wait = (uint32_t)radarGapSec * 1000;
      if (gap <= 10 && radarBackoff > wait) wait = radarBackoff;
      radarDue = millis() + wait;
    }
    vTaskDelay(100 / portTICK_PERIOD_MS);
  }
}

// ---------- UI drawing ----------

static void drawTabBar() {
  const int margin = 6;
  const int gap = 2;
  const int tabW = (SCREEN_W - 2 * margin - gap * (TAB_COUNT - 1)) / TAB_COUNT;
  tft.setTextFont(1);
  tft.setTextSize(1);
  tft.setTextDatum(MC_DATUM);
  for (int i = 0; i < TAB_COUNT; i++) {
    int x = margin + i * (tabW + gap);
    int cx = x + tabW / 2;
    int cy = TAB_Y + TAB_H / 2;
    if (i == g_tab) {
      tft.fillRect(x, TAB_Y, tabW, TAB_H, TFT_ORANGE);
      tft.setTextColor(TFT_BLACK, TFT_ORANGE);
    } else {
      tft.fillRect(x, TAB_Y, tabW, TAB_H, TFT_BLACK);
      tft.drawRect(x, TAB_Y, tabW, TAB_H, TFT_LIGHTGREY);
      tft.setTextColor(TFT_WHITE, TFT_BLACK);
    }
    tft.drawString(TAB_NAMES[i], cx, cy);
  }
  tft.setTextDatum(TL_DATUM);
}

static void clearContent() {
  tft.fillRect(0, CONTENT_Y, SCREEN_W, CONTENT_H, TFT_BLACK);
}

static void drawWaiting(const char *line1, const char *line2) {
  tft.setTextFont(4);
  tft.setTextSize(1);
  tft.setTextDatum(MC_DATUM);
  tft.setTextColor(TFT_WHITE, TFT_BLACK);
  tft.drawString(line1, SCREEN_W / 2, 100);
  tft.drawString(line2, SCREEN_W / 2, 132);
  tft.setTextDatum(TL_DATUM);
}

static void drawLinkMarker() {
  const int x = 212, y = 222, w = 102, h = 16;
  tft.fillRect(x, y, w, h, TFT_BLACK);
  if (g_tab == TAB_WIFI) return;
  if (g_linkLost && g_state.valid) {
    tft.fillRect(x, y, w, h, TFT_RED);
    tft.setTextFont(1);
    tft.setTextSize(1);
    tft.setTextDatum(MC_DATUM);
    tft.setTextColor(TFT_WHITE, TFT_RED);
    tft.drawString("LINK LOST", x + w / 2, y + h / 2);
    tft.setTextDatum(TL_DATUM);
  }
}

static void fmtClock(const StateData &s, uint32_t nowMs, char *out, size_t n) {
  int64_t t = s.serverUnix + s.offsetSec + (int64_t)((nowMs - s.fetchedAtMs) / 1000);
  time_t tt = (time_t)t;
  struct tm tmv;
  gmtime_r(&tt, &tmv);
  snprintf(out, n, "%02d:%02d", tmv.tm_hour, tmv.tm_min);
}

static void drawClockBlock() {
  // Uses g_state under lock.
  char clock[8];
  char sub[16];
  xSemaphoreTake(g_lock, portMAX_DELAY);
  fmtClock(g_state, millis(), clock, sizeof(clock));
  snprintf(sub, sizeof(sub), "%s %s", g_state.weekday, g_state.date[8] ? g_state.date + 8 : "");
  xSemaphoreGive(g_lock);
  tft.fillRect(220, 22, 92, 60, TFT_BLACK);
  tft.setTextFont(4);
  tft.setTextSize(1);
  tft.setTextDatum(TL_DATUM);
  tft.setTextColor(TFT_YELLOW, TFT_BLACK);
  tft.drawString(clock, 226, 26);
  tft.setTextFont(2);
  tft.setTextColor(TFT_LIGHTGREY, TFT_BLACK);
  tft.drawString(sub, 226, 58);
}

static void drawNow() {
  clearContent();
  xSemaphoreTake(g_lock, portMAX_DELAY);
  if (!g_state.valid) {
    xSemaphoreGive(g_lock);
    drawWaiting("WAITING FOR", "SERVER");
    return;
  }
  StateData s = g_state;
  xSemaphoreGive(g_lock);

  // Big temperature: digits in font 8, degree ring and unit letter drawn by hand.
  char tempTxt[12];
  snprintf(tempTxt, sizeof(tempTxt), "%.0f", s.temp);
  tft.setTextFont(8);
  tft.setTextSize(1);
  tft.setTextDatum(TL_DATUM);
  tft.setTextColor(TFT_WHITE, TFT_BLACK);
  tft.drawString(tempTxt, 10, 26);
  int tw = tft.textWidth(tempTxt);
  int cx = 10 + tw + 12;
  int cy = 26 + 12;
  tft.drawCircle(cx, cy, 6, TFT_WHITE);
  tft.drawCircle(cx, cy, 5, TFT_WHITE);
  tft.setTextFont(4);
  tft.drawString(s.unitTemp[0] ? s.unitTemp : "C", cx + 14, 28);

  // Server clock and date.
  drawClockBlock();

  // Feels like.
  char feels[24];
  snprintf(feels, sizeof(feels), "FEELS %.0f%s", s.feels, s.unitTemp[0] == 'F' ? "F" : "C");
  printAt(12, 106, feels, TFT_LIGHTGREY, 4, 16);

  // Condition.
  printAt(12, 142, s.condition[0] ? s.condition : "-", TFT_CYAN, 2, 34);

  // Wind (only when the server sent it).
  if (s.hasWind) {
    char wind[32];
    snprintf(wind, sizeof(wind), "WIND %.0f KM/H %s", s.wind, s.windDir);
    printAt(12, 162, wind, TFT_WHITE, 2, 34);
  }

  // Location name small, bottom left.
  printAt(12, 198, s.location[0] ? s.location : "-", TFT_LIGHTGREY, 2, 32);
}

static void fmtFrameTime(int64_t frameTime, int32_t offsetSec, char *out, size_t n) {
  time_t t = (time_t)(frameTime + offsetSec);
  struct tm tmv;
  gmtime_r(&t, &tmv);
  snprintf(out, n, "%02d:%02d", tmv.tm_hour, tmv.tm_min);
}

static void drawRadarFrameText() {
  RadarMeta r;
  xSemaphoreTake(g_lock, portMAX_DELAY);
  r = g_radar;
  int32_t off = g_state.valid ? g_state.offsetSec : 0;
  xSemaphoreGive(g_lock);
  tft.fillRect(0, 166, SCREEN_W, 20, TFT_BLACK);
  if (r.ready && r.count > 0) {
    char ft[8];
    fmtFrameTime(r.times[g_frameIdx % r.count], off, ft, sizeof(ft));
    char line[32];
    snprintf(line, sizeof(line), "FRAME %d/%d  %s", g_frameIdx + 1, r.count, ft);
    tft.setTextFont(2);
    tft.setTextSize(1);
    tft.setTextDatum(TC_DATUM);
    tft.setTextColor(TFT_LIGHTGREY, TFT_BLACK);
    tft.drawString(line, SCREEN_W / 2, 170);
    tft.setTextDatum(TL_DATUM);
  }
}

// Draw one cached radar frame from flash, row by row through a line buffer.
static void drawRadarFrame(int idx) {
  char path[16];
  snprintf(path, sizeof(path), "/r%d.bin", idx);
  File f = LittleFS.open(path, "r");
  if (!f) return;
  uint8_t head[22];
  if (f.read(head, 22) != 22) {
    f.close();
    return;
  }
  uint32_t magic = (uint32_t)head[0] | ((uint32_t)head[1] << 8) | ((uint32_t)head[2] << 16) | ((uint32_t)head[3] << 24);
  uint16_t w = (uint16_t)head[6] | ((uint16_t)head[7] << 8);
  uint16_t h = (uint16_t)head[8] | ((uint16_t)head[9] << 8);
  uint16_t palCount = (uint16_t)head[20] | ((uint16_t)head[21] << 8);
  if (magic != RADAR_FRAME_MAGIC || w != RADAR_W || h != RADAR_H || palCount != 17) {
    f.close();
    return;
  }
  uint16_t pal[17];
  uint8_t palBytes[17 * 2];
  if (f.read(palBytes, sizeof(palBytes)) != (int)sizeof(palBytes)) {
    f.close();
    return;
  }
  for (int i = 0; i < 17; i++) {
    pal[i] = (uint16_t)palBytes[i * 2] | ((uint16_t)palBytes[i * 2 + 1] << 8);
  }
  tft.setSwapBytes(true);
  tft.startWrite();
  for (int y = 0; y < RADAR_H; y++) {
    if (f.read(g_frameLine, RADAR_W) != RADAR_W) break;
    for (int x = 0; x < RADAR_W; x++) {
      uint8_t v = g_frameLine[x];
      g_pixelLine[x] = pal[v < 17 ? v : 0];
    }
    tft.pushImage(RADAR_X, RADAR_Y + y, RADAR_W, 1, g_pixelLine);
  }
  tft.endWrite();
  tft.setSwapBytes(false);
  f.close();
}

static void drawRadar() {
  clearContent();
  RadarMeta r;
  xSemaphoreTake(g_lock, portMAX_DELAY);
  r = g_radar;
  xSemaphoreGive(g_lock);
  if (!r.ready || r.count == 0) {
    drawWaiting("WAITING FOR", "RADAR");
    return;
  }
  if (g_frameIdx >= r.count) g_frameIdx = 0;
  drawRadarFrame(g_frameIdx);
  drawRadarFrameText();
}

static const int HOURLY_ROWS = 8;
static const int HOURLY_ROW_H = 22;
static const int HOURLY_Y0 = 20;

static void drawHourlyButtons(int pages) {
  const int by = 208, bh = 22;
  tft.fillRect(0, by, SCREEN_W, bh, TFT_BLACK);
  tft.setTextFont(2);
  tft.setTextSize(1);
  tft.setTextDatum(MC_DATUM);
  const int bw = 130;
  // PREV button
  tft.drawRect(8, by, bw, bh, g_hourPage > 0 ? TFT_CYAN : TFT_DARKGREY);
  tft.setTextColor(g_hourPage > 0 ? TFT_CYAN : TFT_DARKGREY, TFT_BLACK);
  tft.drawString("PREV", 8 + bw / 2, by + bh / 2);
  // NEXT button
  int nx = SCREEN_W - 8 - bw;
  tft.drawRect(nx, by, bw, bh, g_hourPage < pages - 1 ? TFT_CYAN : TFT_DARKGREY);
  tft.setTextColor(g_hourPage < pages - 1 ? TFT_CYAN : TFT_DARKGREY, TFT_BLACK);
  tft.drawString("NEXT", nx + bw / 2, by + bh / 2);
  // Page number
  char pg[12];
  snprintf(pg, sizeof(pg), "%d/%d", g_hourPage + 1, pages);
  tft.setTextColor(TFT_LIGHTGREY, TFT_BLACK);
  tft.drawString(pg, SCREEN_W / 2, by + bh / 2);
  tft.setTextDatum(TL_DATUM);
}

static void drawHourly() {
  clearContent();
  xSemaphoreTake(g_lock, portMAX_DELAY);
  if (!g_state.valid || g_state.hourCount == 0) {
    xSemaphoreGive(g_lock);
    drawWaiting("WAITING FOR", "SERVER");
    return;
  }
  StateData s = g_state;
  xSemaphoreGive(g_lock);
  int pages = (s.hourCount + HOURLY_ROWS - 1) / HOURLY_ROWS;
  if (g_hourPage >= pages) g_hourPage = pages - 1;
  if (g_hourPage < 0) g_hourPage = 0;
  int start = g_hourPage * HOURLY_ROWS;
  tft.setTextFont(2);
  tft.setTextSize(1);
  tft.setTextDatum(TL_DATUM);
  for (int i = 0; i < HOURLY_ROWS; i++) {
    int ei = start + i;
    if (ei >= s.hourCount) break;
    const HourRow &h = s.hours[ei];
    int y = HOURLY_Y0 + i * HOURLY_ROW_H;
    char temp[12];
    snprintf(temp, sizeof(temp), "%.0f", h.temp);
    char cond[48];
    if (h.hasPop) snprintf(cond, sizeof(cond), "%s %d%%", h.condition, (int)(h.pop + 0.5f));
    else snprintf(cond, sizeof(cond), "%s", h.condition);
    tft.setTextColor(TFT_WHITE, TFT_BLACK);
    printAt(8, y, h.time, TFT_WHITE, 2, 6);
    printAt(58, y, temp, TFT_YELLOW, 2, 6);
    printAt(118, y, cond, TFT_CYAN, 2, 24);
  }
  drawHourlyButtons(pages);
}

static void drawWeekly() {
  clearContent();
  xSemaphoreTake(g_lock, portMAX_DELAY);
  if (!g_state.valid || g_state.dayCount == 0) {
    xSemaphoreGive(g_lock);
    drawWaiting("WAITING FOR", "SERVER");
    return;
  }
  StateData s = g_state;
  xSemaphoreGive(g_lock);
  const int y0 = 22, rowH = 27;
  for (int i = 0; i < s.dayCount && i < 7; i++) {
    const DayRow &d = s.days[i];
    int y = y0 + i * rowH;
    char hl[20];
    snprintf(hl, sizeof(hl), "%.0f/%.0f", d.hi, d.lo);
    printAt(8, y, d.weekday, TFT_WHITE, 2, 4);
    printAt(72, y, hl, TFT_YELLOW, 2, 9);
    printAt(166, y, d.condition[0] ? d.condition : "-", TFT_CYAN, 2, 18);
  }
}

static void startPortalAp();
static void redrawContent();
static void drawTouchCheck();
static void startTouchTest();
static void handleTouchTestTap(uint16_t rx, uint16_t ry, int sx, int sy);

// ---------- WIFI tab: list, keyboard, result, touch check ----------

static const uint8_t KA_SHIFT = 128;
static const uint8_t KA_DEL = 129;
static const uint8_t KA_PAGE = 130;
static const uint8_t KA_SPACE = 131;
static const uint8_t KA_DONE = 132;

struct KeyDef {
  uint8_t slot;
  uint8_t span;
  const char *label;
  uint8_t action;
};

// Letters page: 10 slots per row, 30 px keys with 2 px gaps.
static const KeyDef KB_LETTERS[4][10] = {
  {{0,1,"q",'q'},{1,1,"w",'w'},{2,1,"e",'e'},{3,1,"r",'r'},{4,1,"t",'t'},{5,1,"y",'y'},{6,1,"u",'u'},{7,1,"i",'i'},{8,1,"o",'o'},{9,1,"p",'p'}},
  {{0,1,"a",'a'},{1,1,"s",'s'},{2,1,"d",'d'},{3,1,"f",'f'},{4,1,"g",'g'},{5,1,"h",'h'},{6,1,"j",'j'},{7,1,"k",'k'},{8,1,"l",'l'},{0,0,"",0}},
  {{0,2,"SHIFT",KA_SHIFT},{2,1,"z",'z'},{3,1,"x",'x'},{4,1,"c",'c'},{5,1,"v",'v'},{6,1,"b",'b'},{7,1,"n",'n'},{8,1,"m",'m'},{9,1,"DEL",KA_DEL},{0,0,"",0}},
  {{0,2,"123",KA_PAGE},{2,3,"",KA_SPACE},{5,1,".",'.'},{6,1,"-",'-'},{7,1,"_",'_'},{8,2,"DONE",KA_DONE},{0,0,"",0},{0,0,"",0},{0,0,"",0},{0,0,"",0}}
};

// Numbers and symbols page.
static const KeyDef KB_SYM[4][10] = {
  {{0,1,"1",'1'},{1,1,"2",'2'},{2,1,"3",'3'},{3,1,"4",'4'},{4,1,"5",'5'},{5,1,"6",'6'},{6,1,"7",'7'},{7,1,"8",'8'},{8,1,"9",'9'},{9,1,"0",'0'}},
  {{0,1,"!",'!'},{1,1,"@",'@'},{2,1,"#",'#'},{3,1,"$",'$'},{4,1,"%",'%'},{5,1,"^",'^'},{6,1,"&",'&'},{7,1,"*",'*'},{8,1,"(",'('},{9,1,")",')'}},
  {{0,1,"+",'+'},{1,1,"=",'='},{2,1,"/",'/'},{3,1,"\\",'\\'},{4,1,":",':'},{5,1,";",';'},{6,1,"'",'\''},{7,1,"\"",'\"'},{8,1,"?",'?'},{9,1,"*",'*'}},
  {{0,2,"ABC",KA_PAGE},{2,3,"",KA_SPACE},{5,1,".",'.'},{6,1,",",','},{7,1,"-",'-'},{8,2,"DONE",KA_DONE},{0,0,"",0},{0,0,"",0},{0,0,"",0},{0,0,"",0}}
};

static void drawButton(int x, int y, int w, int h, const char *label, uint16_t col) {
  tft.drawRect(x, y, w, h, col);
  tft.setTextFont(1);
  tft.setTextSize(1);
  tft.setTextDatum(MC_DATUM);
  tft.setTextColor(col, TFT_BLACK);
  tft.drawString(label, x + w / 2, y + h / 2);
  tft.setTextDatum(TL_DATUM);
}

static void drawSignalBars(int x, int y, int8_t rssi) {
  int lvl = rssi >= -55 ? 4 : rssi >= -67 ? 3 : rssi >= -78 ? 2 : 1;
  for (int i = 0; i < 4; i++) {
    int bh = 4 + i * 3;
    tft.fillRect(x + i * 5, y + 15 - bh, 3, bh, i < lvl ? TFT_GREEN : TFT_DARKGREY);
  }
}

static void drawLockIcon(int x, int y, bool secured) {
  if (!secured) return;
  tft.drawRect(x + 3, y + 3, 6, 6, TFT_LIGHTGREY);
  tft.fillRect(x + 1, y + 8, 10, 7, TFT_LIGHTGREY);
}

static void adjustBright(int delta) {
  int b = (int)g_cfg.bright + delta;
  if (b < 8) b = 8;
  if (b > 255) b = 255;
  xSemaphoreTake(g_lock, portMAX_DELAY);
  g_cfg.bright = (uint8_t)b;
  applyBrightness((uint8_t)b);
  xSemaphoreGive(g_lock);
  saveConfig();
  Serial.printf("brightness %u\n", (unsigned)b);
}

static void drawWifiList() {
  clearContent();
  WifiShared w;
  DevConfig cfg;
  xSemaphoreTake(g_lock, portMAX_DELAY);
  w = g_wifi;
  cfg = g_cfg;
  xSemaphoreGive(g_lock);

  bool connected = WiFi.status() == WL_CONNECTED;
  char line[56];
  if (connected) {
    snprintf(line, sizeof(line), "SSID %s", WiFi.SSID().c_str());
    printAt(8, 20, line, TFT_WHITE, 2, 27);
    IPAddress ip = WiFi.localIP();
    snprintf(line, sizeof(line), "IP %u.%u.%u.%u  %d dBm", ip[0], ip[1], ip[2], ip[3], (int)WiFi.RSSI());
    printAt(8, 38, line, TFT_GREEN, 1, 36);
  } else {
    printAt(8, 20, "NOT CONNECTED", TFT_YELLOW, 2, 20);
    if (g_portalMode) snprintf(line, sizeof(line), "phone AP: Bedside-Setup");
    else if (cfg.ssid[0]) snprintf(line, sizeof(line), "saved: %s", cfg.ssid);
    else snprintf(line, sizeof(line), "no saved network");
    printAt(8, 38, line, TFT_LIGHTGREY, 1, 36);
  }
  if (cfg.ssid[0]) drawButton(246, 20, 68, 18, "FORGET", TFT_RED);

  drawButton(6, 58, 56, 20, "SCAN", TFT_CYAN);
  drawButton(66, 58, 64, 20, "DIM -", TFT_CYAN);
  drawButton(134, 58, 64, 20, "BRT +", TFT_CYAN);
  drawButton(202, 58, 46, 20, "CAL", TFT_LIGHTGREY);
  snprintf(line, sizeof(line), "B %u", (unsigned)cfg.bright);
  printAt(254, 64, line, TFT_LIGHTGREY, 1, 8);

  if (w.scanning) {
    tft.setTextFont(2);
    tft.setTextDatum(MC_DATUM);
    tft.setTextColor(TFT_WHITE, TFT_BLACK);
    tft.drawString("SCANNING...", SCREEN_W / 2, 130);
    tft.setTextDatum(TL_DATUM);
    return;
  }
  if (w.netCount == 0) {
    tft.setTextFont(2);
    tft.setTextDatum(MC_DATUM);
    tft.setTextColor(TFT_LIGHTGREY, TFT_BLACK);
    tft.drawString("NO NETWORKS FOUND", SCREEN_W / 2, 120);
    tft.drawString("tap SCAN to try again", SCREEN_W / 2, 144);
    tft.setTextDatum(TL_DATUM);
    return;
  }
  int pages = (w.netCount + WIFI_ROWS_PER_PAGE - 1) / WIFI_ROWS_PER_PAGE;
  if (g_wifiPage >= pages) g_wifiPage = pages - 1;
  if (g_wifiPage < 0) g_wifiPage = 0;
  int start = g_wifiPage * WIFI_ROWS_PER_PAGE;
  for (int i = 0; i < WIFI_ROWS_PER_PAGE; i++) {
    int idx = start + i;
    if (idx >= w.netCount) break;
    int y = 82 + i * 20;
    tft.drawRect(4, y, 312, 19, TFT_DARKGREY);
    printAt(8, y + 2, w.nets[idx].ssid, TFT_WHITE, 2, 24);
    drawLockIcon(276, y, w.nets[idx].secured);
    drawSignalBars(298, y, w.nets[idx].rssi);
  }
  // Page buttons.
  const int by = 208, bh = 24, bw = 120;
  tft.setTextFont(1);
  tft.setTextDatum(MC_DATUM);
  tft.drawRect(8, by, bw, bh, g_wifiPage > 0 ? TFT_CYAN : TFT_DARKGREY);
  tft.setTextColor(g_wifiPage > 0 ? TFT_CYAN : TFT_DARKGREY, TFT_BLACK);
  tft.drawString("PREV", 8 + bw / 2, by + bh / 2);
  int nx = SCREEN_W - 8 - bw;
  tft.drawRect(nx, by, bw, bh, g_wifiPage < pages - 1 ? TFT_CYAN : TFT_DARKGREY);
  tft.setTextColor(g_wifiPage < pages - 1 ? TFT_CYAN : TFT_DARKGREY, TFT_BLACK);
  tft.drawString("NEXT", nx + bw / 2, by + bh / 2);
  snprintf(line, sizeof(line), "%d/%d", g_wifiPage + 1, pages);
  tft.setTextColor(TFT_LIGHTGREY, TFT_BLACK);
  tft.drawString(line, SCREEN_W / 2, by + bh / 2);
  tft.setTextDatum(TL_DATUM);
}

static void drawWifiKeyboard() {
  clearContent();
  char line[56];
  snprintf(line, sizeof(line), "WIFI %s", g_pickSsid);
  printAt(8, 20, line, TFT_CYAN, 2, 30);

  // Password box: plain text, always visible (no masking).
  tft.drawRect(8, 40, 248, 22, TFT_LIGHTGREY);
  printAt(12, 43, g_pwLen ? g_pw : "-", TFT_WHITE, 2, 28);
  drawButton(262, 40, 50, 22, g_pwShow ? "HIDE" : "SHOW", TFT_CYAN);

  // Keys.
  const KeyDef (*table)[10] = (g_kbPage == 0) ? KB_LETTERS : KB_SYM;
  for (int row = 0; row < WIFI_KB_ROWS; row++) {
    int x0 = (g_kbPage == 0 && row == 1) ? 17 : WIFI_KB_MARGIN;
    int ky = WIFI_KB_Y0 + row * WIFI_KB_ROW_H;
    for (int i = 0; i < 10; i++) {
      const KeyDef &k = table[row][i];
      if (k.span == 0) continue;
      int kx = x0 + k.slot * (WIFI_KB_SLOT_W + WIFI_KB_GAP);
      int kw = k.span * WIFI_KB_SLOT_W + (k.span - 1) * WIFI_KB_GAP;
      uint16_t bg = TFT_NAVY;
      uint16_t fg = TFT_WHITE;
      if (k.action == KA_SHIFT) {
        bg = g_kbShift ? TFT_ORANGE : TFT_DARKGREY;
        fg = g_kbShift ? TFT_BLACK : TFT_WHITE;
      } else if (k.action == KA_PAGE || k.action == KA_DEL) {
        bg = TFT_DARKGREY;
      } else if (k.action == KA_SPACE) {
        bg = TFT_DARKGREY;
      } else if (k.action == KA_DONE) {
        bg = TFT_DARKGREEN;
      }
      tft.fillRoundRect(kx, ky, kw, WIFI_KB_KEY_H, 3, bg);
      const char *label = k.label;
      char one[2] = {0, 0};
      if (k.action == KA_SPACE) {
        label = "SPACE";
      } else if (k.action < 128 && k.action >= 'a' && k.action <= 'z' && g_kbShift) {
        one[0] = (char)(k.action - 'a' + 'A');
        label = one;
      }
      tft.setTextDatum(MC_DATUM);
      if (strlen(label) == 1) {
        tft.setTextFont(2);
        tft.setTextColor(fg, bg);
        tft.drawString(label, kx + kw / 2, ky + WIFI_KB_KEY_H / 2);
      } else {
        tft.setTextFont(1);
        tft.setTextColor(fg, bg);
        tft.drawString(label, kx + kw / 2, ky + WIFI_KB_KEY_H / 2);
      }
    }
  }
  tft.setTextDatum(TL_DATUM);
}

static void drawWifiResult() {
  clearContent();
  WifiShared w;
  DevConfig cfg;
  xSemaphoreTake(g_lock, portMAX_DELAY);
  w = g_wifi;
  cfg = g_cfg;
  xSemaphoreGive(g_lock);
  bool connected = w.connState == CONN_CONNECTED || WiFi.status() == WL_CONNECTED;
  char line[56];
  tft.setTextFont(2);
  tft.setTextSize(1);
  if (w.connState == CONN_ERROR) {
    tft.setTextFont(4);
    tft.setTextDatum(MC_DATUM);
    tft.setTextColor(TFT_RED, TFT_BLACK);
    tft.drawString("CONNECTION", SCREEN_W / 2, 52);
    tft.drawString("FAILED", SCREEN_W / 2, 84);
    const char *msg = w.connError == ERR_AUTH ? "WRONG PASSWORD" : w.connError == ERR_NOT_FOUND ? "NETWORK NOT FOUND" : "TIMEOUT";
    tft.setTextFont(2);
    tft.setTextColor(TFT_YELLOW, TFT_BLACK);
    tft.drawString(msg, SCREEN_W / 2, 120);
    tft.setTextColor(TFT_LIGHTGREY, TFT_BLACK);
    tft.drawString(cfg.ssid, SCREEN_W / 2, 142);
    // RETRY / NETWORKS buttons.
    tft.drawRect(30, 168, 120, 40, TFT_GREEN);
    tft.setTextColor(TFT_GREEN, TFT_BLACK);
    tft.drawString("RETRY", 90, 188);
    tft.drawRect(170, 168, 120, 40, TFT_CYAN);
    tft.setTextColor(TFT_CYAN, TFT_BLACK);
    tft.drawString("NETWORKS", 230, 188);
    tft.setTextDatum(TL_DATUM);
    return;
  }
  if (connected) {
    tft.setTextFont(4);
    tft.setTextDatum(MC_DATUM);
    tft.setTextColor(TFT_GREEN, TFT_BLACK);
    tft.drawString("CONNECTED", SCREEN_W / 2, 56);
    tft.setTextFont(2);
    tft.setTextColor(TFT_WHITE, TFT_BLACK);
    tft.drawString(cfg.ssid, SCREEN_W / 2, 106);
    snprintf(line, sizeof(line), "IP %s", w.connIp[0] ? w.connIp : "(waiting)");
    tft.setTextColor(TFT_CYAN, TFT_BLACK);
    tft.drawString(line, SCREEN_W / 2, 132);
    snprintf(line, sizeof(line), "signal %d dBm", (int)w.connRssi);
    tft.setTextColor(TFT_LIGHTGREY, TFT_BLACK);
    tft.drawString(line, SCREEN_W / 2, 158);
    tft.drawString("opening NOW...", SCREEN_W / 2, 196);
    tft.setTextDatum(TL_DATUM);
    return;
  }
  tft.setTextFont(4);
  tft.setTextDatum(MC_DATUM);
  tft.setTextColor(TFT_YELLOW, TFT_BLACK);
  tft.drawString("CONNECTING", SCREEN_W / 2, 70);
  tft.setTextFont(2);
  tft.setTextColor(TFT_WHITE, TFT_BLACK);
  tft.drawString(w.connSsid, SCREEN_W / 2, 118);
  tft.setTextColor(TFT_LIGHTGREY, TFT_BLACK);
  tft.drawString("please wait...", SCREEN_W / 2, 144);
  tft.setTextDatum(TL_DATUM);
}

static void drawWifi() {
  if (g_wifiView == WIFI_VIEW_KEYBOARD) drawWifiKeyboard();
  else if (g_wifiView == WIFI_VIEW_RESULT) drawWifiResult();
  else drawWifiList();
}

static void wifiSubmitPassword() {
  xSemaphoreTake(g_lock, portMAX_DELAY);
  strncpy(g_cfg.ssid, g_pickSsid, sizeof(g_cfg.ssid) - 1);
  g_cfg.ssid[sizeof(g_cfg.ssid) - 1] = 0;
  strncpy(g_cfg.pass, g_pw, sizeof(g_cfg.pass) - 1);
  g_cfg.pass[sizeof(g_cfg.pass) - 1] = 0;
  strncpy(g_wifi.reqSsid, g_pickSsid, 32);
  g_wifi.reqSsid[32] = 0;
  strncpy(g_wifi.reqPass, g_pw, 64);
  g_wifi.reqPass[64] = 0;
  g_wifi.connectRequest = true;
  g_wifi.connState = CONN_CONNECTING;
  g_wifi.connError = ERR_NONE;
  g_wifiVersion++;
  xSemaphoreGive(g_lock);
  saveConfig();
  g_wifiView = WIFI_VIEW_RESULT;
  g_connOkMs = 0;
  redrawContent();
}

static int keyHit(int x, int y) {
  if (y < WIFI_KB_Y0 || y >= WIFI_KB_Y0 + WIFI_KB_ROWS * WIFI_KB_ROW_H) return -1;
  int row = (y - WIFI_KB_Y0) / WIFI_KB_ROW_H;
  int ry = WIFI_KB_Y0 + row * WIFI_KB_ROW_H;
  if (y >= ry + WIFI_KB_KEY_H) return -1;
  int x0 = (g_kbPage == 0 && row == 1) ? 17 : WIFI_KB_MARGIN;
  const KeyDef *keys = (g_kbPage == 0) ? KB_LETTERS[row] : KB_SYM[row];
  for (int i = 0; i < 10; i++) {
    const KeyDef &k = keys[i];
    if (k.span == 0) continue;
    int kx = x0 + k.slot * (WIFI_KB_SLOT_W + WIFI_KB_GAP);
    int kw = k.span * WIFI_KB_SLOT_W + (k.span - 1) * WIFI_KB_GAP;
    if (x >= kx && x < kx + kw) return k.action;
  }
  return -1;
}

static void wifiKeyPress(int action) {
  if (action < 0) return;
  if (action < 128) {
    char c = (char)action;
    if (g_kbShift && c >= 'a' && c <= 'z') c = (char)(c - 'a' + 'A');
    if (g_pwLen < 64) {
      g_pw[g_pwLen++] = c;
      g_pw[g_pwLen] = 0;
    }
    g_kbShift = false;
  } else if (action == KA_SHIFT) {
    g_kbShift = !g_kbShift;
  } else if (action == KA_DEL) {
    if (g_pwLen > 0) g_pw[--g_pwLen] = 0;
  } else if (action == KA_PAGE) {
    g_kbPage = (g_kbPage + 1) % 2;
    g_kbShift = false;
  } else if (action == KA_SPACE) {
    if (g_pwLen < 64) {
      g_pw[g_pwLen++] = ' ';
      g_pw[g_pwLen] = 0;
    }
  } else if (action == KA_DONE) {
    wifiSubmitPassword();
    return;
  }
  redrawContent();
}

static void handleWifiTap(int x, int y) {
  if (g_wifiView == WIFI_VIEW_KEYBOARD) {
    if (y >= 40 && y <= 62 && x >= 262 && x <= 312) {
      g_pwShow = !g_pwShow;
      redrawContent();
      return;
    }
    int action = keyHit(x, y);
    if (action >= 0) wifiKeyPress(action);
    return;
  }
  if (g_wifiView == WIFI_VIEW_RESULT) {
    uint8_t st = CONN_IDLE;
    xSemaphoreTake(g_lock, portMAX_DELAY);
    st = g_wifi.connState;
    xSemaphoreGive(g_lock);
    if (st == CONN_ERROR && y >= 168 && y <= 208) {
      if (x >= 30 && x <= 150) {
        // RETRY with the saved credentials.
        xSemaphoreTake(g_lock, portMAX_DELAY);
        strncpy(g_wifi.reqSsid, g_cfg.ssid, 32);
        g_wifi.reqSsid[32] = 0;
        strncpy(g_wifi.reqPass, g_cfg.pass, 64);
        g_wifi.reqPass[64] = 0;
        g_wifi.connectRequest = true;
        g_wifi.connState = CONN_CONNECTING;
        g_wifi.connError = ERR_NONE;
        g_wifiVersion++;
        xSemaphoreGive(g_lock);
        g_connOkMs = 0;
        redrawContent();
      } else if (x >= 170 && x <= 290) {
        g_wifiView = WIFI_VIEW_LIST;
        requestScan();
        redrawContent();
      }
    }
    return;
  }

  // List view.
  WifiShared w;
  DevConfig cfg;
  xSemaphoreTake(g_lock, portMAX_DELAY);
  w = g_wifi;
  cfg = g_cfg;
  xSemaphoreGive(g_lock);

  // FORGET saved network (brings back the phone fallback access point).
  if (cfg.ssid[0] && x >= 246 && x <= 314 && y >= 20 && y <= 38) {
    xSemaphoreTake(g_lock, portMAX_DELAY);
    g_cfg.ssid[0] = 0;
    g_cfg.pass[0] = 0;
    g_wifi.connState = CONN_IDLE;
    g_wifi.connError = ERR_NONE;
    g_wifiVersion++;
    xSemaphoreGive(g_lock);
    saveConfig();
    WiFi.disconnect(true, false);
    startPortalAp();
    requestScan();
    redrawContent();
    return;
  }
  if (y >= 58 && y <= 78) {
    if (x >= 6 && x <= 62) {
      requestScan();
      redrawContent();
      return;
    }
    if (x >= 66 && x <= 130) {
      adjustBright(-32);
      redrawContent();
      return;
    }
    if (x >= 134 && x <= 198) {
      adjustBright(+32);
      redrawContent();
      return;
    }
    if (x >= 202 && x <= 248) {
      startTouchTest();
      return;
    }
  }
  if (y >= 208 && y <= 232) {
    int pages = (w.netCount + WIFI_ROWS_PER_PAGE - 1) / WIFI_ROWS_PER_PAGE;
    if (pages < 1) pages = 1;
    if (x >= 8 && x <= 128 && g_wifiPage > 0) {
      g_wifiPage--;
      redrawContent();
      return;
    }
    if (x >= 192 && x <= 312 && g_wifiPage < pages - 1) {
      g_wifiPage++;
      redrawContent();
      return;
    }
  }
  if (y >= 82 && y <= 202 && x >= 4 && x <= 316) {
    int row = (y - 82) / 20;
    int idx = g_wifiPage * WIFI_ROWS_PER_PAGE + row;
    if (idx < w.netCount) {
      strncpy(g_pickSsid, w.nets[idx].ssid, 32);
      g_pickSsid[32] = 0;
      g_pwLen = 0;
      g_pw[0] = 0;
      g_pwShow = false;
      g_kbShift = false;
      g_kbPage = 0;
      g_wifiView = WIFI_VIEW_KEYBOARD;
      redrawContent();
    }
  }
}

// First-run touch check: tap the yellow corner target; SKIP is allowed.
static void drawTouchCheck() {
  tft.fillScreen(TFT_BLACK);
  tft.fillRect(4, 4, 70, 70, TFT_YELLOW);
  tft.drawRect(34, 34, 10, 10, TFT_BLACK);
  tft.setTextFont(2);
  tft.setTextSize(1);
  tft.setTextDatum(TL_DATUM);
  tft.setTextColor(TFT_WHITE, TFT_BLACK);
  tft.drawString("TOUCH CHECK", 10, 86);
  tft.setTextColor(TFT_LIGHTGREY, TFT_BLACK);
  tft.drawString("Tap the yellow box", 10, 108);
  tft.drawString("in the top-left corner.", 10, 126);
  tft.drawString("If it misses, adjust the", 10, 150);
  tft.drawString("TOUCH_* constants.", 10, 168);
  tft.drawRect(226, 204, 86, 28, TFT_CYAN);
  tft.setTextDatum(MC_DATUM);
  tft.setTextColor(TFT_CYAN, TFT_BLACK);
  tft.drawString("SKIP", 269, 218);
  tft.setTextDatum(TL_DATUM);
}

static void handleCalibTap(int x, int y) {
  if (x >= 4 && x <= 74 && y >= 4 && y <= 74) {
    g_touchCalibActive = false;
    saveTouchOk();
    Serial.println("touch check passed");
    tft.fillScreen(TFT_BLACK);
    drawTabBar();
    redrawContent();
    return;
  }
  if (x >= 226 && x <= 312 && y >= 204 && y <= 232) {
    g_touchCalibActive = false;
    saveTouchOk();
    Serial.println("touch check skipped");
    tft.fillScreen(TFT_BLACK);
    drawTabBar();
    redrawContent();
    return;
  }
  tft.fillRect(10, 188, 210, 16, TFT_BLACK);
  printAt(10, 190, "MISSED, try the yellow box", TFT_RED, 1, 32);
  tft.drawCircle(x, y, 4, TFT_RED);
  Serial.printf("touch check miss at %d,%d\n", x, y);
}

// Four-corner touch test (started from the WIFI screen CAL button).
// Tap top-left, top-right, bottom-right, bottom-left in that order.
static const int TT_X[4] = {6, 258, 258, 6};
static const int TT_Y[4] = {6, 6, 178, 178};
static const char *TT_NAMES[4] = {"TOP-LEFT", "TOP-RIGHT", "BOTTOM-RIGHT", "BOTTOM-LEFT"};

static void drawTouchTest() {
  tft.fillScreen(TFT_BLACK);
  for (int i = 0; i < 4; i++) {
    if (!g_touchTestDone && i == g_touchTestStep) {
      tft.fillRect(TT_X[i], TT_Y[i], 56, 56, TFT_YELLOW);
    } else {
      tft.drawRect(TT_X[i], TT_Y[i], 56, 56, TFT_DARKGREY);
    }
  }
  tft.setTextSize(1);
  tft.setTextDatum(MC_DATUM);
  tft.setTextFont(2);
  tft.setTextColor(TFT_WHITE, TFT_BLACK);
  tft.drawString("TOUCH TEST", SCREEN_W / 2, 78);
  if (g_touchTestDone) {
    if (!g_touchTestBadX && !g_touchTestBadY) {
      tft.setTextFont(4);
      tft.setTextColor(TFT_GREEN, TFT_BLACK);
      tft.drawString("PASS", SCREEN_W / 2, 116);
    } else {
      tft.setTextFont(4);
      tft.setTextColor(TFT_RED, TFT_BLACK);
      const char *msg = (g_touchTestBadX && g_touchTestBadY) ? "X+Y FLIPPED"
                        : g_touchTestBadX ? "X FLIPPED" : "Y FLIPPED";
      tft.drawString(msg, SCREEN_W / 2, 116);
    }
    tft.setTextFont(2);
    tft.setTextColor(TFT_LIGHTGREY, TFT_BLACK);
    tft.drawString("tap to close", SCREEN_W / 2, 150);
  } else {
    tft.setTextFont(2);
    tft.setTextColor(TFT_YELLOW, TFT_BLACK);
    tft.drawString(TT_NAMES[g_touchTestStep], SCREEN_W / 2, 110);
    tft.setTextColor(TFT_LIGHTGREY, TFT_BLACK);
    tft.drawString("tap the yellow corner", SCREEN_W / 2, 134);
    tft.drawString("in the screen corner", SCREEN_W / 2, 152);
  }
  tft.setTextDatum(TL_DATUM);
}

static void startTouchTest() {
  g_touchTestActive = true;
  g_touchTestDone = false;
  g_touchTestStep = 0;
  g_touchTestBadX = 0;
  g_touchTestBadY = 0;
  Serial.println("touch test start: tap TOP-LEFT, TOP-RIGHT, BOTTOM-RIGHT, BOTTOM-LEFT");
  drawTouchTest();
}

static void handleTouchTestTap(uint16_t rx, uint16_t ry, int sx, int sy) {
  if (g_touchTestDone) {
    g_touchTestActive = false;
    Serial.println("touch test closed");
    tft.fillScreen(TFT_BLACK);
    drawTabBar();
    redrawContent();
    return;
  }
  // Which screen quarter did the mapped point land in?
  int ox = (sx >= SCREEN_W / 2) ? 1 : 0;
  int oy = (sy >= SCREEN_H / 2) ? 1 : 0;
  // Expected quarters: TL 0,0 / TR 1,0 / BR 1,1 / BL 0,1.
  int ex = (g_touchTestStep == 1 || g_touchTestStep == 2) ? 1 : 0;
  int ey = (g_touchTestStep == 2 || g_touchTestStep == 3) ? 1 : 0;
  if (ox != ex) g_touchTestBadX = 1;
  if (oy != ey) g_touchTestBadY = 1;
  Serial.printf("touch test %u %s: raw %u,%u -> %d,%d (expected %s)\n",
                (unsigned)(g_touchTestStep + 1), TT_NAMES[g_touchTestStep],
                rx, ry, sx, sy, (ox == ex && oy == ey) ? "ok" : "WRONG");
  g_touchTestStep++;
  if (g_touchTestStep >= 4) {
    g_touchTestDone = true;
    if (!g_touchTestBadX && !g_touchTestBadY) Serial.println("touch test result: PASS");
    else if (g_touchTestBadX && g_touchTestBadY) Serial.println("touch test result: X+Y FLIPPED");
    else if (g_touchTestBadX) Serial.println("touch test result: X FLIPPED");
    else Serial.println("touch test result: Y FLIPPED");
  }
  drawTouchTest();
}

static void redrawContent() {
  switch (g_tab) {
    case TAB_NOW: drawNow(); break;
    case TAB_RADAR: drawRadar(); break;
    case TAB_HOURLY: drawHourly(); break;
    case TAB_WEEKLY: drawWeekly(); break;
    case TAB_WIFI: drawWifi(); break;
  }
  drawLinkMarker();
}

// ---------- Settings / setup web page ----------

static String escHtml(const char *s) {
  String out;
  for (const char *p = s; *p; p++) {
    if (*p == '&') out += "&amp;";
    else if (*p == '<') out += "&lt;";
    else if (*p == '>') out += "&gt;";
    else if (*p == '"') out += "&quot;";
    else out += *p;
  }
  return out;
}

static void sendSettingsPage(const String &note) {
  DevConfig cfg;
  xSemaphoreTake(g_lock, portMAX_DELAY);
  cfg = g_cfg;
  xSemaphoreGive(g_lock);
  String html;
  html.reserve(2000);
  html += "<!DOCTYPE html><html><head><meta charset='utf-8'>";
  html += "<meta name='viewport' content='width=device-width,initial-scale=1'>";
  html += "<title>Bedside display</title></head><body style='font-family:sans-serif;max-width:420px;margin:16px'>";
  html += "<h2>Bedside weather display</h2>";
  if (g_portalMode) {
    html += "<p>Join WiFi <b>Bedside-Setup</b>, enter your home WiFi. The board finds the weather app on the network by itself. Save and the board reboots.</p>";
  }
  if (note.length()) html += "<p><b>" + note + "</b></p>";
  html += "<form method='POST' action='/save'>";
  html += "<p>WiFi name<br><input name='ssid' style='width:100%' value='" + escHtml(cfg.ssid) + "'></p>";
  html += "<p>WiFi password<br><input name='pass' type='password' style='width:100%' placeholder='leave empty to keep current'></p>";
  html += "<p>Screen brightness (8-255)<br><input name='bright' type='number' min='8' max='255' style='width:100%' value='" + String(cfg.bright) + "'></p>";
  html += "<p><input type='submit' value='Save' style='padding:10px 18px;font-size:16px'></p>";
  html += "<details><summary>Advanced: set server address by hand</summary>";
  html += "<p><small>Weather app host<br><input name='host' style='width:100%' value='" + escHtml(cfg.host) + "' placeholder='found automatically'></small></p>";
  html += "<p><small>Weather app port<br><input name='port' type='number' style='width:100%' value='" + String(cfg.port) + "'></small></p>";
  html += "<p><small>Leave host empty to find the server automatically.</small></p></details>";
  html += "</form>";
  if (cfg.host[0]) {
    html += "<p><small>Server: " + escHtml(cfg.host) + ":" + String(cfg.port) + "</small></p>";
  } else {
    html += "<p><small>Server: not found yet (searching)</small></p>";
  }
  html += "</body></html>";
  g_server.send(200, "text/html", html);
}

static void handleRoot() {
  sendSettingsPage("");
}

static void handleSave() {
  String ssid = g_server.arg("ssid");
  String pass = g_server.arg("pass");
  String host = g_server.arg("host");
  int port = g_server.arg("port").toInt();
  int bright = g_server.arg("bright").toInt();
  if (bright < 8) bright = 8;
  if (bright > 255) bright = 255;

  DevConfig cfg;
  xSemaphoreTake(g_lock, portMAX_DELAY);
  cfg = g_cfg;
  xSemaphoreGive(g_lock);

  bool wifiChanged = false;
  if (ssid.length() > 0 && strncmp(cfg.ssid, ssid.c_str(), sizeof(cfg.ssid) - 1) != 0) {
    strncpy(cfg.ssid, ssid.c_str(), sizeof(cfg.ssid) - 1);
    cfg.ssid[sizeof(cfg.ssid) - 1] = 0;
    wifiChanged = true;
  }
  if (pass.length() > 0) {
    if (strncmp(cfg.pass, pass.c_str(), sizeof(cfg.pass) - 1) != 0) wifiChanged = true;
    strncpy(cfg.pass, pass.c_str(), sizeof(cfg.pass) - 1);
    cfg.pass[sizeof(cfg.pass) - 1] = 0;
  }
  if (port <= 0 || port > 65535) port = 8765;
  if (host.length() > 0) {
    // Manual override from the Advanced line.
    char cleaned[64];
    cleanHost(host.c_str(), cleaned, sizeof(cleaned), (uint16_t &)port);
    strncpy(cfg.host, cleaned, sizeof(cfg.host) - 1);
    cfg.host[sizeof(cfg.host) - 1] = 0;
    cfg.port = (uint16_t)port;
  } else {
    // Automatic discovery: clear any saved address.
    cfg.host[0] = 0;
    cfg.port = (uint16_t)port;
  }

  bool needWifi = g_portalMode && cfg.ssid[0] == 0;
  if (needWifi) {
    sendSettingsPage("WiFi name is required.");
    return;
  }
  bool brightChanged = cfg.bright != (uint8_t)bright;
  cfg.bright = (uint8_t)bright;
  xSemaphoreTake(g_lock, portMAX_DELAY);
  g_cfg = cfg;
  xSemaphoreGive(g_lock);
  saveConfig();
  if (brightChanged) {
    xSemaphoreTake(g_lock, portMAX_DELAY);
    applyBrightness((uint8_t)bright);
    xSemaphoreGive(g_lock);
  }

  String html;
  html.reserve(600);
  html += "<!DOCTYPE html><html><head><meta charset='utf-8'><meta name='viewport' content='width=device-width,initial-scale=1'><title>Saved</title></head><body style='font-family:sans-serif;max-width:420px;margin:16px'>";
  if (g_portalMode || wifiChanged) {
    html += "<h2>Saved</h2><p>The board reboots and connects to WiFi <b>" + escHtml(cfg.ssid) + ".</b> It finds the weather app by itself.</p>";
    g_server.send(200, "text/html", html + "</body></html>");
    delay(1200);
    ESP.restart();
  } else {
    html += "<h2>Saved</h2><p>New settings are active.</p><p><a href='/'>Back to settings</a></p></body></html>";
    g_server.send(200, "text/html", html);
  }
}

static void handleNotFound() {
  if (g_portalMode) {
    // Captive portal: send every unknown URL to the settings page.
    g_server.sendHeader("Location", String("http://192.168.4.1/"), true);
    g_server.send(302, "text/plain", "");
  } else {
    g_server.send(404, "text/plain", "not found");
  }
}

static void startWebServer() {
  g_server.on("/", HTTP_GET, handleRoot);
  g_server.on("/save", HTTP_POST, handleSave);
  g_server.onNotFound(handleNotFound);
  g_server.begin();
}


// Phone setup fallback: access point + portal, kept beside the on-screen WIFI setup.
static void startPortalAp() {
  if (g_portalMode) return;
  g_portalMode = true;
  WiFi.mode(WIFI_AP_STA);
  WiFi.softAP("Bedside-Setup");
  g_dns.start(53, "*", WiFi.softAPIP());
  Serial.println("portal AP 192.168.4.1 (phone fallback)");
}

// ---------- Touch actions ----------

static int tabAt(int x, int y) {
  if (y < TAB_Y - 2 || y > TAB_Y + TAB_H + 4) return -1;
  const int margin = 6, gap = 2;
  const int tabW = (SCREEN_W - 2 * margin - gap * (TAB_COUNT - 1)) / TAB_COUNT;
  for (int i = 0; i < TAB_COUNT; i++) {
    int tx = margin + i * (tabW + gap);
    if (x >= tx && x < tx + tabW) return i;
  }
  return -1;
}

static void switchTab(int tab) {
  if (tab < 0 || tab >= TAB_COUNT) return;
  g_tab = tab;
  drawTabBar();
  if (g_tab == TAB_RADAR) {
    g_frameIdx = 0;
    g_lastFrameMs = millis();
  }
  if (g_tab == TAB_WIFI && g_wifiView == WIFI_VIEW_LIST) {
    bool need = false;
    xSemaphoreTake(g_lock, portMAX_DELAY);
    need = !g_wifi.scanning && g_wifi.netCount == 0;
    xSemaphoreGive(g_lock);
    if (need) requestScan();
  }
  redrawContent();
}

static void handleTap(int x, int y) {
  if (g_touchTestActive) {
    return; // handled in handleTouch with the raw point
  }
  if (g_touchCalibActive) {
    handleCalibTap(x, y);
    return;
  }
  int t = tabAt(x, y);
  if (t >= 0) {
    switchTab(t);
    return;
  }
  if (g_tab == TAB_HOURLY) {
    const int by = 208, bh = 22, bw = 130;
    if (y >= by && y <= by + bh) {
      xSemaphoreTake(g_lock, portMAX_DELAY);
      int count = g_state.valid ? g_state.hourCount : 0;
      xSemaphoreGive(g_lock);
      int pages = (count + HOURLY_ROWS - 1) / HOURLY_ROWS;
      if (pages < 1) pages = 1;
      if (x >= 8 && x <= 8 + bw && g_hourPage > 0) {
        g_hourPage--;
        drawHourly();
        drawLinkMarker();
      } else if (x >= SCREEN_W - 8 - bw && x <= SCREEN_W - 8 && g_hourPage < pages - 1) {
        g_hourPage++;
        drawHourly();
        drawLinkMarker();
      }
    }
  }
  if (g_tab == TAB_WIFI) handleWifiTap(x, y);
}

static void handleTouch() {
  uint16_t rx, ry;
  if (touchReadRaw(rx, ry)) {
    if (!g_touchDown) {
      g_touchDown = true;
      int sx, sy;
      touchMap(rx, ry, ROTATION, sx, sy);
      if (g_touchTestActive) {
        handleTouchTestTap(rx, ry, sx, sy);
      } else {
        Serial.printf("touch raw %u,%u -> %d,%d\n", rx, ry, sx, sy);
        handleTap(sx, sy);
      }
    }
  } else {
    g_touchDown = false;
  }
}

// ---------- setup / loop ----------

void setup() {
  Serial.begin(115200);
  delay(100);
  Serial.println();
  Serial.println("Bedside weather display starting");

  loadConfig();

  // Backlight on GPIO 21 with PWM for brightness control.
  ledcAttach(PIN_BACKLIGHT, 5000, 8);
  ledcWrite(PIN_BACKLIGHT, g_cfg.bright);
  g_bright = g_cfg.bright;

  touchBegin();
  tft.init();
  tft.setRotation(ROTATION);
  tft.fillScreen(TFT_BLACK);
  Serial.printf("TFT %dx%d rot %d\n", tft.width(), tft.height(), ROTATION);

  g_lock = xSemaphoreCreateMutex();
  LittleFS.begin(true);
  WiFi.setAutoReconnect(true);

  bool connected = false;
  if (g_cfg.ssid[0] != 0) {
    drawTabBar();
    clearContent();
    drawWaiting("CONNECTING", "TO WIFI");
    WiFi.mode(WIFI_STA);
    WiFi.begin(g_cfg.ssid, g_cfg.pass);
    uint32_t start = millis();
    while (WiFi.status() != WL_CONNECTED && millis() - start < 12000) {
      delay(200);
    }
    connected = WiFi.status() == WL_CONNECTED;
    if (connected) {
      Serial.print("WiFi ok, IP ");
      Serial.println(WiFi.localIP());
    }
  }

  // Bring the network stack up before the web server opens its socket.
  g_portalMode = false;
  if (!connected) {
    if (g_cfg.ssid[0] == 0) Serial.println("no WiFi saved: WIFI tab + phone setup AP fallback");
    else Serial.println("WiFi connect failed: WIFI tab + phone setup AP fallback");
    g_tab = TAB_WIFI;
    startPortalAp();
  }
  WiFi.setSleep(false);
  startWebServer();
  if (connected) {
    if (MDNS.begin("bedside")) Serial.println("mDNS started (host bedside.local)");
    else Serial.println("mDNS start failed");
    g_tab = TAB_NOW;
    redrawContent();
  } else {
    requestScan();
    redrawContent();
  }
  drawTabBar();
  xTaskCreatePinnedToCore(networkTask, "net", 12288, NULL, 1, NULL, 0);

  // First run: short touch check so taps are known to land before typing.
  if (!loadTouchOk()) {
    g_touchCalibActive = true;
    drawTouchCheck();
    Serial.println("touch check shown: tap yellow corner box");
  }
}

void loop() {
  if (g_portalMode) g_dns.processNextRequest();
  g_server.handleClient();
  handleTouch();

  uint32_t now = millis();
  bool stateChanged = false, radarChanged = false, wifiChanged = false, valid = false, lost = true;
  static uint32_t seenWifiVersion = 0;
  xSemaphoreTake(g_lock, portMAX_DELAY);
  if (g_stateVersion != g_seenStateVersion) {
    g_seenStateVersion = g_stateVersion;
    stateChanged = true;
  }
  if (g_radarVersion != g_seenRadarVersion) {
    g_seenRadarVersion = g_radarVersion;
    radarChanged = true;
  }
  if (g_wifiVersion != seenWifiVersion) {
    seenWifiVersion = g_wifiVersion;
    wifiChanged = true;
  }
  valid = g_state.valid;
  lost = g_linkLost;
  xSemaphoreGive(g_lock);

  if (stateChanged) {
    g_seenValid = valid;
    if (g_tab != TAB_RADAR && g_tab != TAB_WIFI) redrawContent();
  }
  if (radarChanged && g_tab == TAB_RADAR) {
    g_frameIdx = 0;
    g_lastFrameMs = now;
    redrawContent();
  }
  if (wifiChanged && g_tab == TAB_WIFI) redrawContent();
  if (valid != g_seenValid || lost != g_seenLinkLost) {
    g_seenValid = valid;
    g_seenLinkLost = lost;
    drawLinkMarker();
  }

  // After a successful WiFi connect, show CONNECTED briefly, then open NOW.
  if (g_tab == TAB_WIFI && g_wifiView == WIFI_VIEW_RESULT) {
    uint8_t st = CONN_IDLE;
    xSemaphoreTake(g_lock, portMAX_DELAY);
    st = g_wifi.connState;
    xSemaphoreGive(g_lock);
    if (st == CONN_CONNECTED) {
      if (g_connOkMs == 0) g_connOkMs = now;
      if (now - g_connOkMs >= 1400) {
        g_connOkMs = 0;
        g_wifiView = WIFI_VIEW_LIST;
        switchTab(TAB_NOW);
      }
    } else {
      g_connOkMs = 0;
    }
  }

  if (g_tab == TAB_NOW && valid) {
    int32_t minute = 0;
    xSemaphoreTake(g_lock, portMAX_DELAY);
    minute = (int32_t)((g_state.serverUnix + g_state.offsetSec + (int64_t)((now - g_state.fetchedAtMs) / 1000)) / 60);
    xSemaphoreGive(g_lock);
    if (minute != g_lastMinute) {
      g_lastMinute = minute;
      drawClockBlock();
    }
  }

  if (g_tab == TAB_RADAR) {
    RadarMeta r;
    xSemaphoreTake(g_lock, portMAX_DELAY);
    r = g_radar;
    xSemaphoreGive(g_lock);
    if (r.ready && r.count > 0 && now - g_lastFrameMs >= RADAR_FRAME_MS) {
      g_lastFrameMs = now;
      g_frameIdx = (g_frameIdx + 1) % r.count;
      drawRadarFrame(g_frameIdx);
      drawRadarFrameText();
    }
  }
  delay(20);
}
