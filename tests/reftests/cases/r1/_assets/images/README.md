<!-- SPDX-License-Identifier: MIT -->
# Image fixtures

The PNG fixtures were made for the reftest suite and are covered by the
project's MIT licence. The AVIF fixtures are encoded from those PNGs for
these tests, also under the MIT licence; they contain no third-party image
data.

They were generated with ImageMagick 7.1.2-36 and `avifenc` 1.4.2 (libavif),
both run as tools and neither linked into Strange Quark. The source PNGs are
`avif-source-8bit.png` (64×48, four flat quadrants), `avif-source-16bit.png`
(the same image at 16 bits per channel), `avif-source-16bit-2x.png` (the
16-bit source scaled to 128×96 for the 2x `image-set` case) and
`avif-source-alpha.png` (the left half at 50% alpha). Reproduce the fixtures
with:

```sh
avifenc --lossless --yuv 444 --depth 8  --cicp 1/1/0 -r full --ignore-icc -s 8 avif-source-8bit.png  avif-lossless-8bit.avif
avifenc -q 80     --yuv 420 --depth 8  --cicp 2/2/6 -r limited --ignore-icc -s 8 avif-source-8bit.png  avif-lossy-420.avif
avifenc -q 100    --yuv 444 --depth 10 --cicp 1/1/1 -r full --ignore-icc -s 8 avif-source-16bit.png avif-10bit-444.avif
avifenc -q 100    --yuv 444 --depth 10 --cicp 1/1/1 -r full --ignore-icc -s 8 avif-source-16bit-2x.png avif-10bit-444-2x.avif
avifenc -q 85     --yuv 422 --depth 10 --cicp 1/1/1 -r limited --ignore-icc -s 8 avif-source-16bit.png avif-10bit-422.avif
avifenc -q 100    --yuv 444 --depth 12 --cicp 1/1/1 -r full --ignore-icc -s 8 avif-source-16bit.png avif-12bit-444.avif
avifenc --lossless --yuv 444 --depth 8  --cicp 1/1/0 -r full --ignore-icc --irot 1 --imir 1 -s 8 avif-source-8bit.png avif-oriented.avif
avifenc --lossless --yuv 444 --depth 8  --cicp 1/1/0 -r full --ignore-icc -s 8 avif-source-alpha.png avif-alpha.avif
```

`avif-gray.avif` is `avif-source-8bit.png` converted to grayscale with
ImageMagick and encoded with `--yuv 400`. `avif-anim.avif` is a two-frame
64×48 sequence (red, then blue) at one frame per second, encoded with
`--fps 1`; the reftest captures its first frame.
