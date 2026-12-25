# Bedside weather display firmware

Firmware for the bedside weather display board: a Freenove FNK0103B
(ESP32-WROOM-32E, 4 MB flash, no PSRAM) with a 2.8 inch ST7789 panel, native
240x320, used in landscape at 320x240, and an XPT2046 touch controller. USB
is a CH340 serial chip, used for power and flashing only.

The default build is the real app. It shows data from the weather app run
with `weather-tui --serve` on the local network (port 8765, plain HTTP, no
TLS). The static test screen is kept as a separate build environment.

## Build and flash

```bash
# real app (default env)
pio run -d firmware/bedside
pio run -d firmware/bedside -t upload --upload-port /dev/ttyUSB0

# static test screen (rotation, scale, colour check)
pio run -d firmware/bedside -e test
pio run -d firmware/bedside -e test -t upload --upload-port /dev/ttyUSB0

# boot log
pio device monitor -b 115200
```

Install PlatformIO Core first (for example `pip install platformio`), so that
`pio` is on your PATH. If the serial port is not `/dev/ttyUSB0`, use the port
that exists on your machine (for example `/dev/ttyACM0`).

## First-time WiFi and server setup (phone)

No WiFi name, password or server address is compiled in. They are stored in
NVS (flash) and set from the phone.

1. On first boot, or when the saved WiFi does not connect, the board starts
   an open setup access point named **Bedside-Setup**.
2. On the phone, join WiFi **Bedside-Setup**.
3. Open `http://192.168.4.1` in the phone browser.
4. Enter your home WiFi name, WiFi password and screen brightness. That is
   all: the board finds the weather app on the local network by itself.
   The server address is only needed in the rare case discovery fails, and
   sits behind the collapsed line "Advanced: set server address by hand".
5. Tap **Save**. The board saves to NVS and reboots into the app.

The PC must run `weather-tui --serve` on the same local network, which
announces itself as mDNS service `_weather-tui._tcp.local.` (instance
`Weather TUI`, TXT `version=1` and the port).

### How the board finds the server

On the network task (never the UI task), in this order:

1. Saved address in NVS, if it answers `GET /api/state` within 2 s.
2. mDNS browse for `_weather-tui._tcp`; the first valid reply wins.
3. Subnet scan of the board's own /24 on TCP 8765 with 60 ms connect
   timeouts; the first host that returns `/api/state` with `version` 1 wins.

The found address is saved in NVS, printed on serial (`discovery: ...`) and
shown as a small line on the settings page. If nothing is found, the board
keeps the WAITING FOR SERVER screen and retries discovery every 30 s, so a
laptop that starts later is still found.

## Settings page while running

When connected in normal mode, open `http://<board-ip>/` from a phone or PC
on the same network. The same form lets you change WiFi and brightness
without reflashing; server address and port are in the collapsed
"Advanced" line (leave the host empty for automatic discovery). Brightness
applies at once; a WiFi change reboots the board.

## What the screen shows

Tabs at the top (14 px strip): **NOW / RADAR / HOURLY / WEEKLY**. Tap a tab
to switch. The active tab is filled orange.

- **NOW**: big temperature, feels like under it, condition, wind (when the
  server sends it), location name small at the bottom, and the server clock
  and date at the top right.
- **RADAR**: the 288x144 radar picture centred, with the location marker
  already drawn in the frame. Frames are cached in flash (LittleFS) and
  animate in order at 600 ms per frame, looping, with the frame time under
  the image.
- **HOURLY**: the rest of today by hour, temperature and condition (with
  precip chance when present). PREV / NEXT buttons page through it.
- **WEEKLY**: 7 rows: weekday, high/low, condition.

Fetching: `/api/state` every 60 s and `/api/radar` to detect new frames
(using `refresh_secs` from the index), then frames are refetched only when
`generated` changes. Network work runs in its own task, so the screen and
touch stay responsive. Retries use backoff up to 60 s.

Offline or error: the last data stays on screen and a small red **LINK
LOST** marker appears at the bottom right. With no data yet (first boot,
before the first fetch) the screen shows **WAITING FOR SERVER**.

## Touch calibration

Touch is read by bit-banging the XPT2046 on pins CLK 25, CS 33, DIN 32,
DOUT 39 (IRQ 36 unused). The controller reports in the portrait panel
orientation (240x320), whatever the screen rotation is. `touchMap()` in
`src/main.cpp` converts raw to portrait pixels, then applies the same
rotation as the TFT (`ROTATION` 0..3), so a later rotation change keeps
touch aligned. For `ROTATION` 1 the mapping is: screen x comes from raw Y,
screen y from raw X.

Constants at the top of `src/main.cpp`:

- `TOUCH_RAW_MIN` / `TOUCH_RAW_MAX` (raw 12-bit range, default 200..3900)
- `TOUCH_PANEL_W` / `TOUCH_PANEL_H` (native portrait panel size, 240x320)
- `TOUCH_SWAP_XY`, `TOUCH_INVERT_X`, `TOUCH_INVERT_Y` (default: Y inverted)

Each tap prints raw and mapped values on serial (115200 baud), e.g.
`touch raw 485,923 -> 62,18`.

### Four-corner touch test

On the WIFI screen tap **CAL**. Four corner targets appear in this order:
top-left, top-right, bottom-right, bottom-left. Tap the yellow corner for
each one. Serial prints the raw and mapped values for each tap and a
result: **PASS**, or **X FLIPPED** / **Y FLIPPED** / **X+Y FLIPPED**. The
screen shows the same result. Tap once more to close the test and return
to the WIFI screen. If an axis is flipped, change `TOUCH_INVERT_X` or
`TOUCH_INVERT_Y` and rebuild. The test is only started from the WIFI
screen, not on every boot; the one-time corner check on first boot stays
as before (`touch_ok` in NVS).

## Pin and panel setup

The TFT_eSPI setup lives in `platformio.ini` build flags:

| Setting | Value |
| --- | --- |
| Driver | ST7789, 240x320 |
| Rotation | 1 (landscape 320x240) |
| Colour order | BGR (`TFT_RGB_ORDER=TFT_BGR`) |
| Inversion | off (`TFT_INVERSION_OFF`) |
| SPI port | HSPI, 80 MHz |
| MISO / MOSI / SCLK | 12 / 13 / 14 |
| CS / DC / RST | 15 / 2 / tied to EN (`-1`) |
| Backlight | GPIO 21, PWM brightness |
| Touch | XPT2046: CLK 25, CS 33, DIN 32, DOUT 39, IRQ 36 |

## Memory

No PSRAM. Radar frames are stored in flash (LittleFS, up to 8 files of
41528 bytes) and drawn one 288-pixel row at a time through small static line
buffers. JSON is parsed into fixed arrays with bounds checks; unknown and
missing keys are skipped. Static RAM use is about 64 KB, flash about 83% of
the app slot.

## Reference files and the stock board code

Vendor files belong in `firmware/bedside/reference/` and **do not edit
them**. No vendor files are stored in this repository. Keep the stock
freenove firmware backup and vendor downloads on your own PC, outside this
repository. See `reference/README.md` for the rules.
