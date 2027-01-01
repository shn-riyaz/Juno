# Third-party notices

`juno/hotkey.py` is adapted from code published under the MIT License.

```
MIT License

Copyright (c) 2026 Abdur Rahim
Copyright (c) 2026 VectorDash contributors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## llama.cpp

Juno runs search by meaning and the answer model on this PC with `llama-server.exe` from
[llama.cpp](https://github.com/ggml-org/llama.cpp) (build b12318), which is published under the MIT License. The engine
is not part of this repository; the release zip ships it in `runtime\llama\`, with the `LICENSE-LLVM-OpenMP` file that
comes with the Windows build (for `libomp.dll`). The Windows build has no copy of llama.cpp's own licence, so it is
reproduced here (this file ships in the zip):

```
MIT License

Copyright (c) 2023-2026 The ggml authors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Models

The model files are not part of this repository. EmbeddingGemma 2 (search) and gemma3:4b (answers on this PC) are
published by Google; their terms (the Gemma Terms of Use, or Apache-2.0 if the model card says so) must be checked on
each model card before the files are offered for download.

The Windows release zip does **not** bundle EmbeddingGemma 2. First-run setup (and Settings → Advanced → Model files)
offers the EmbeddingGemma 2 text model (`embeddinggemma-2-text-q8_0.gguf`, an 8-bit GGUF conversion of
[EmbeddingGemma 2](https://huggingface.co/google/embeddinggemma-2) by Google DeepMind) and the optional picture
projector (`embeddinggemma-2-mmproj.gguf`) for download, each verified by SHA-256 before use. Use of the models must
follow the Apache License 2.0 terms and the
[Gemma Prohibited Use Policy](https://ai.google.dev/gemma/prohibited_use_policy). Juno is not affiliated with Google.

## UI framework (Windows)

**Made with Slint.** The Windows desktop interface is built with [Slint](https://slint.dev) under the Slint
Royalty-Free License (see the [Slint licensing terms](https://github.com/slint-ui/slint/blob/master/LICENSE.md)).

## Reading code and emails (Windows)

Functions and calls in source code are read with [tree-sitter](https://github.com/tree-sitter/tree-sitter) and its
grammars for Rust, TypeScript, JavaScript, Go and C# (MIT License; Copyright (c) 2018 Max Brunsfeld, and the authors of
each grammar). Saved emails are read with [mail-parser](https://github.com/stalwartlabs/mail-parser) (Apache-2.0 or MIT)
and [cfb](https://github.com/mdsteele/rust-cfb) (MIT License; Copyright (c) 2017 Matthew D. Steele).

## Reading text in pictures

The Windows app falls back to `Windows.Media.Ocr`, which is part of Windows and not in the release zip, when the models
below are missing; screenshot memory uses it first.

Juno uses three OCR models from
[PaddleOCR](https://github.com/PaddlePaddle/PaddleOCR) (PP-OCRv6 detection and recognition, and the PP-OCR text
direction classifier) as converted to ONNX by [RapidOCR](https://github.com/RapidAI/RapidOCR); both projects publish
them under the Apache License 2.0. The models run in [ONNX Runtime](https://github.com/microsoft/onnxruntime) (MIT
License), which can use `DirectML.dll` ([DirectML](https://github.com/microsoft/DirectML), MIT License) when present
for the graphics card.

## Optional ffmpeg

Video frame extraction can optionally use `ffmpeg.exe` from [FFmpeg](https://ffmpeg.org) when provided next to
`Juno.exe` (via `build-windows.py --ffmpeg`) or installed on `PATH`. FFmpeg is not part of this repository; if
distributed alongside Juno, check the licence (LGPL or GPL) of the specific FFmpeg build you include.

## Provider logos

`juno/assets/logos/` holds the Claude, Anthropic and OpenAI marks as SVGs from
[Simple Icons](https://simpleicons.org) (simple-icons 13.21.0, CC0 1.0). The logos are trademarks of their
respective owners and are used only to identify which provider answers in Juno; no endorsement is implied.
`pc.svg` (the "On this PC" mark) was drawn for Juno.
