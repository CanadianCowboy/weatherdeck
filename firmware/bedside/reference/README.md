# Vendor reference files (read-only)

This folder is a place for the original Freenove files for the FNK0103B
board, so the stock board code is saved and never overwritten. Examples:

- `FNK0114B_2.8_240x320_ST7789.h` (official Freenove TFT_eSPI setup)
- Freenove example sketches shipped with the board
- Freenove miner firmware source and flash files

Rules for this folder:

- Do not edit, rename or delete the vendor files.
- Do not copy them into `src/` or use them as the active sketch.
- The active sketch only uses the settings listed in `../README.md`, set as
  PlatformIO build flags in `../platformio.ini`.
- Do not commit vendor files or flash backups. The repository `.gitignore`
  ignores files in this folder except this README.

No vendor files are stored in the repository right now. Copy them in from the
board's vendor package on your own PC before you rely on this folder as a
backup.

## Stock flash backup

The stock Freenove miner firmware was read from the board over USB before any
new sketch was written. The 4 MB flash backup stays outside this public
repository on the owner's PC. Keep your own backup outside the repository too.
