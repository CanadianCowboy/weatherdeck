# Freenove 2.8" weather display case - print files

Print files for the Freenove FNK0103B / FNK0114B 2.8" ST7789 TN touch display
(board E32R28T-1). The screen sits in landscape. Assembled size:
**91.4 x 55.4 x 15.9 mm**.

The case is two printed parts: the Face and the Back Cover. The Freenove
board slides into the Face from the back, the Back Cover goes on, and four
M3 x 12 mm screws hold the parts together.

## Files

Both parts are in millimetres and already in print orientation.

| File | Part | Size (mm) | Triangles |
| --- | --- | --- | --- |
| `freenove_face.stl` | Face (bezel down) | 91.4 x 55.4 x 12.3 | 48,010 |
| `freenove_back_cover.stl` | Back Cover (outer back down) | 91.4 x 55.4 x 9.1 | 55,616 |
| `freenove_weather_case.3mf` | Face + Back Cover as two named objects | - | 103,626 |

**Which format to use:** use the **STL files** with any slicer (one file per
part). Use the **3MF** to open both parts in one file; the two objects are
named `Face` and `Back Cover`. The 3MF unit is `millimeter`. Both meshes are
closed and manifold (0 open edges, 0 non-manifold edges).

Only the Face and Back Cover are printed. The Freenove board model, the STEP
reference files, the screws and the design source files are not in this
folder and are not part of the release files.

- `freenove_face.stl`: volume 12,152.58 mm3, sha256
  `2ace1efa731339de3be0f4f21dff07a42b6dc69ed060d448656a93ccc9e47efb`.
- `freenove_back_cover.stl`: volume 18,233.45 mm3, sha256
  `c047f16c5d190b4c0f90250c096a2cc04aae7533f9ad37b7ff98ae3ea37f8249`.

## Print settings

Material: **PETG** (or PLA). Nozzle 0.4 mm, layer height 0.2 mm, 3 walls
(1.2 mm), top/bottom 4 layers, infill 20 % (grid or gyroid).

| Part | Orientation on bed | Supports | Notes |
| --- | --- | --- | --- |
| Face | Bezel face **down** on the bed (z = 0 to 12.3). | None. | The glass pocket ceiling is a bridge, and the bezel opening is small. Insert holes are blind holes; the USB window is closed on all sides. |
| Back Cover | Outer back **down** on the bed (z = 0 to 9.1). | None. | Counterbores start at the bed; the O3.4 holes bridge above them; the 4 supports stand 5.5 mm up. |

Do not rotate or scale the parts. The face is 12.15 cm3 and the back cover is
18.23 cm3 (about 15 g and 23 g in PETG at 100 % solid; less with 3 walls and
20 % infill).

## Hardware

- 4 x **M3 x 12 mm button-head screws** (ISO 7380), 4 pcs. The length is
  under-head: 1.7 mm in the cover, 5.5 mm in the support, 1.6 mm in the board,
  3.2 mm of thread in the face.
- 4 x M3 heat-set inserts, OD 4.0 to 4.2 mm, 3.5 to 4 mm long. Install flush
  with the PCB seat. For self-tapping M3 screws instead, use a face model with
  2.50 mm insert holes and export the face again.
- The Face and Back Cover are the only printed parts. The Freenove board is
  the only other item needed.

## Assembly

Order: board into face, cover on, screws in.

1. Install the 4 heat-set inserts in the face holes.
2. Slide the board straight into the face from the back, glass first. Nothing
   is in its path.
3. Put the cover on. Its 4 supports touch the PCB back at the corners around
   the board holes.
4. Fit the 4 screws from the back, through the cover supports and the board
   corner holes.
5. Plug the USB-C cable in through the side window.

## Licence

The case files in this folder are released under the MIT Licence. See
[`../../LICENSE`](../../LICENSE).
