# Vasilka 0.2.0 third-party notices

Vasilka code is covered by the accompanying MIT LICENSE. Each component below retains its own terms. The Windows ZIP includes the referenced license texts in `licenses/`.

## CLAP HTSAT unfused

- [LAION CLAP](https://huggingface.co/laion/clap-htsat-unfused), LAION and the authors of [Large-Scale Contrastive Language-Audio Pretraining with Feature Fusion and Keyword-to-Caption Augmentation](https://arxiv.org/abs/2211.06687). The original model is marked Apache-2.0. See Apache-2.0.txt.
- [Xenova ONNX conversion](https://huggingface.co/Xenova/clap-htsat-unfused/tree/c28f2883575e590e04d3146ff0713c2448d691ba) for Transformers.js. This revision identifies LAION as its base and supplies no independent license declaration or NOTICE. Distribution relies on the [upstream Apache license](https://www.apache.org/licenses/LICENSE-2.0) for this mechanical format conversion. Vasilka distributes the two ONNX files, config.json, preprocessor_config.json, tokenizer.json and tokenizer_config.json unchanged. [Pinned checksums](https://github.com/eigulys/Vasilka-R/blob/v0.2.0/crates/vasilka-catalog/src/clap-assets.json).
- [RoBERTa](https://huggingface.co/FacebookAI/roberta-base) tokenizer, Facebook AI Research, with GPT-2 BPE data from OpenAI. See fairseq.txt and GPT-2.txt.

## Native libraries and fonts

- [ONNX Runtime](https://github.com/microsoft/onnxruntime) 1.32.0 CPU, Microsoft Corporation, MIT. The unmodified DLL comes from the [Windows x64 wheel](https://pypi.org/project/onnxruntime/1.32.0/). See ONNX-LICENSE, ONNX-ThirdPartyNotices.txt and ONNX-Privacy.md. Vasilka disables runtime telemetry.
- Microsoft Visual C++ 14.44 x64 redistributable runtime, Microsoft Corporation. The four application-local DLLs are distributed with Vasilka under Microsoft's [Visual Studio redistribution terms](https://learn.microsoft.com/en-us/visualstudio/releases/2022/redistribution). Keep the package updated for runtime fixes.
- Liberation Sans under the SIL Open Font License, see OFL-LiberationSans.txt. Rust-dependencies.txt lists the Rust crates and bundled egui font notices. Source for unmodified MPL-2.0 components, including Symphonia, is available at the listed version-specific crates.io links. See MPL-2.0.txt and BSL-1.0.txt.

## FFmpeg

Vasilka calls separate, replaceable FFmpeg 9.1 and ffprobe executables. Copyright FFmpeg developers. [FFmpeg](https://ffmpeg.org/) is distributed under LGPL 2.1 or later in this configuration. See COPYING.LGPLv2.1 and FFmpeg-LICENSE.md. No source patches, external codec libraries, GPL or nonfree options. [Matching source archive](https://github.com/eigulys/Vasilka-R/releases/download/v0.2.0/ffmpeg-9.1.tar.xz) from [upstream](https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz), SHA-256 `1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433`.

Build from the extracted source tree in a Windows MSYS shell with GNU Make 4.4.1 and w64devkit GCC 16.2.0 on PATH.

```sh
sh configure --target-os=mingw32 --arch=x86_64 --disable-autodetect --disable-network --disable-doc --disable-debug --disable-x86asm --disable-everything --disable-avdevice --disable-ffplay --disable-swscale --enable-protocol=file,pipe --enable-demuxer=aac,aiff,asf,au,caf,flac,matroska,mov,mp3,ogg,wav,wv,ape,ac3 --enable-decoder=aac,aac_latm,ac3,eac3,alac,ape,flac,mp1,mp2,mp3,opus,vorbis,wavpack,wmav1,wmav2,wmapro,wmalossless,wmavoice,pcm*,adpcm* --enable-parser=aac,aac_latm,ac3,flac,mpegaudio,opus,vorbis --enable-filter=aresample,aformat,anull --enable-encoder=pcm_f32le --enable-muxer=pcm_f32le
make -j5 ffmpeg.exe ffprobe.exe
```
