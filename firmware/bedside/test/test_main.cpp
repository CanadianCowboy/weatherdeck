// Bedside weather display board: static test screen.
//
// Hardware: Freenove FNK0103B, ESP32-WROOM-32E, 2.8 inch ST7789 320x240
// panel (native 240x320), XPT2046 touch, CH340 USB serial.
//
// This sketch is a static test pattern only: no WiFi, no server, no data
// fetch. It checks rotation, scale, overscan and colour order on the real
// panel. Change ROTATION below (1 or 3) if the picture is upside down.

#include <Arduino.h>
#include <TFT_eSPI.h>

// TFT_eSPI rotation value compiled into this build.
// 1 and 3 are the two landscape options. 1 is the first choice.
#ifndef ROTATION
#define ROTATION 1
#endif

#define STR_HELPER(x) #x
#define STR(x) STR_HELPER(x)

// Backlight is on GPIO 21 and is driven high to turn it on.
#define PIN_BACKLIGHT 21

static const int TAB_COUNT = 5;
static const int TAB_BAR_Y = 4;
static const int TAB_BAR_H = 14;

TFT_eSPI tft = TFT_eSPI();

// 1 px border on the exact outer edge, plus corner blocks and an X across
// the full panel, so overscan, offset or a wrong rotation is obvious.
static void drawBorderAndCross(int w, int h) {
  tft.drawFastHLine(0, 0, w, TFT_WHITE);
  tft.drawFastHLine(0, h - 1, w, TFT_WHITE);
  tft.drawFastVLine(0, 0, h, TFT_WHITE);
  tft.drawFastVLine(w - 1, 0, h, TFT_WHITE);

  // Thin diagonal X in dark grey so text stays readable on top.
  tft.drawLine(0, 0, w - 1, h - 1, TFT_DARKGREY);
  tft.drawLine(w - 1, 0, 0, h - 1, TFT_DARKGREY);

  // Yellow corner markers: 10 px arms, 2 px thick.
  const int arm = 10;
  const int th = 2;
  // top-left
  tft.fillRect(0, 0, arm, th, TFT_YELLOW);
  tft.fillRect(0, 0, th, arm, TFT_YELLOW);
  // top-right
  tft.fillRect(w - arm, 0, arm, th, TFT_YELLOW);
  tft.fillRect(w - th, 0, th, arm, TFT_YELLOW);
  // bottom-left
  tft.fillRect(0, h - th, arm, th, TFT_YELLOW);
  tft.fillRect(0, h - arm, th, arm, TFT_YELLOW);
  // bottom-right
  tft.fillRect(w - arm, h - th, arm, th, TFT_YELLOW);
  tft.fillRect(w - th, h - arm, th, arm, TFT_YELLOW);
}

// Thin tab strip at the top, sized like the final dashboard tabs.
static void drawTabBar(int w) {
  static const char *labels[TAB_COUNT] = {"DASH", "RADAR", "INTEL", "ALERTS", "HELP"};
  const int margin = 16;
  const int gap = 2;
  const int tabW = (w - 2 * margin - gap * (TAB_COUNT - 1)) / TAB_COUNT;

  tft.setTextFont(1);
  tft.setTextSize(1);
  tft.setTextDatum(MC_DATUM);

  for (int i = 0; i < TAB_COUNT; i++) {
    int x = margin + i * (tabW + gap);
    int cx = x + tabW / 2;
    int cy = TAB_BAR_Y + TAB_BAR_H / 2;
    if (i == 0) {
      tft.fillRect(x, TAB_BAR_Y, tabW, TAB_BAR_H, TFT_ORANGE);
      tft.setTextColor(TFT_BLACK);
    } else {
      tft.drawRect(x, TAB_BAR_Y, tabW, TAB_BAR_H, TFT_LIGHTGREY);
      tft.setTextColor(TFT_WHITE);
    }
    tft.drawString(labels[i], cx, cy);
  }
  tft.setTextDatum(TL_DATUM);
}

// Big temperature-like digits ("-23" plus a drawn degree ring), sized to be
// readable from about a metre away. The degree ring is drawn with circles so
// it does not depend on the built-in font glyph set.
static void drawBigTemperature(int x, int y) {
  tft.setTextFont(8); // 75 px tall
  tft.setTextSize(1);
  tft.setTextDatum(TL_DATUM);
  tft.setTextColor(TFT_WHITE);
  tft.drawString("-23", x, y);

  int tw = tft.textWidth("-23");
  int cx = x + tw + 12;
  int cy = y + 12;
  tft.drawCircle(cx, cy, 6, TFT_WHITE);
  tft.drawCircle(cx, cy, 5, TFT_WHITE);

  // Small "C" beside the degrees.
  tft.setTextFont(4); // 26 px tall
  tft.drawString("C", cx + 14, y + 2);
}

// Four boxes with known pixel heights, each holding its own size as text.
// Glyph sizes use the built-in TFT_eSPI fonts: 8 px (font 1), 16 px (font 2),
// 24 px (font 1 x3) and 32 px (font 2 x2).
static void drawScaleBoxes(int x, int bottom, int w) {
  const int heights[4] = {32, 24, 16, 12};
  const int boxW = 46;
  const int gap = 10;
  const char *labels[4] = {"32", "24", "16", "12"};
  const int fonts[4] = {2, 1, 2, 1};
  const int sizes[4] = {2, 3, 1, 1};

  (void)w; // kept for a wider board later; boxes keep exact pixel sizes

  for (int i = 0; i < 4; i++) {
    int bx = x + i * (boxW + gap);
    int by = bottom - heights[i];
    tft.drawRect(bx, by, boxW, heights[i], TFT_CYAN);
    tft.setTextFont(fonts[i]);
    tft.setTextSize(sizes[i]);
    tft.setTextDatum(MC_DATUM);
    tft.setTextColor(TFT_CYAN);
    tft.drawString(labels[i], bx + boxW / 2, by + heights[i] / 2);
  }
  tft.setTextSize(1);
  tft.setTextDatum(TL_DATUM);
}

// Colour bar: white, red, green, blue, black. The black segment gets a grey
// outline so its edges are visible. Swapped red/blue means the panel is RGB
// where the setup says BGR.
static void drawColourBar(int x, int y, int w, int h) {
  const uint16_t colours[5] = {TFT_WHITE, TFT_RED, TFT_GREEN, TFT_BLUE, TFT_BLACK};
  const int segW = w / 5;

  for (int i = 0; i < 5; i++) {
    int sx = x + i * segW;
    int sw = (i == 4) ? (w - 4 * segW) : segW;
    tft.fillRect(sx, y, sw, h, colours[i]);
    if (i == 0 || i == 4) {
      tft.drawRect(sx, y, sw, h, TFT_LIGHTGREY);
    }
  }
}

static void drawColourLabels(int x, int y, int w) {
  static const char *names[5] = {"WHITE", "RED", "GREEN", "BLUE", "BLACK"};
  const int segW = w / 5;

  tft.setTextFont(1);
  tft.setTextSize(1);
  tft.setTextDatum(TC_DATUM);
  tft.setTextColor(TFT_WHITE);
  for (int i = 0; i < 5; i++) {
    tft.drawString(names[i], x + i * segW + segW / 2, y);
  }
  tft.setTextDatum(TL_DATUM);
}

void setup() {
  // Hold the backlight on so the panel is bright as soon as it starts.
  pinMode(PIN_BACKLIGHT, OUTPUT);
  digitalWrite(PIN_BACKLIGHT, HIGH);

  Serial.begin(115200);
  delay(100);

  tft.init();
  tft.setRotation(ROTATION);
  tft.fillScreen(TFT_BLACK);

  int w = tft.width();
  int h = tft.height();

  Serial.print("TFT size after setRotation(");
  Serial.print(ROTATION);
  Serial.print("): ");
  Serial.print(w);
  Serial.print("x");
  Serial.println(h);

  drawTabBar(w);
  drawBorderAndCross(w, h);

  // Big digits on the left, rotation label on the right.
  drawBigTemperature(14, 34);

  tft.setTextFont(4); // 26 px tall
  tft.setTextSize(1);
  tft.setTextDatum(TL_DATUM);
  tft.setTextColor(TFT_YELLOW);
  char rotLabel[20];
  snprintf(rotLabel, sizeof(rotLabel), "ROTATION %s", STR(ROTATION));
  tft.drawString(rotLabel, w - tft.textWidth(rotLabel) - 12, 62);

  tft.setTextFont(2); // 16 px tall
  tft.setTextSize(1);
  tft.setTextColor(TFT_WHITE);
  tft.drawString("READ FROM 1 m", w - tft.textWidth("READ FROM 1 m") - 12, 96);

  // Smaller readable line under the big digits.
  tft.drawString("TOP IS TAB BAR", 14, 116);

  // Scale check: four boxes, 32 / 24 / 16 / 12 px tall.
  drawScaleBoxes(14, 178, w - 28);
  tft.setTextFont(1);
  tft.setTextSize(1);
  tft.setTextColor(TFT_WHITE);
  tft.drawString("SCALE BOXES: 32 24 16 12 px TALL", 14, 184);

  // Colour order check.
  drawColourBar(14, 198, w - 28, 14);
  drawColourLabels(14, 215, w - 28);

  // Footer: actual size reported by the panel and the rotation in use.
  char footer[48];
  snprintf(footer, sizeof(footer), "ST7789  TFT %dx%d  ROT %d", w, h, ROTATION);
  tft.setTextFont(1);
  tft.setTextSize(1);
  tft.setTextColor(TFT_LIGHTGREY);
  tft.drawString(footer, 14, 228);
}

void loop() {
  // Static test screen: nothing to update.
  delay(1000);
}
