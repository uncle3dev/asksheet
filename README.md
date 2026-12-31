# AskSheet

A desktop app that answers questions about your Excel and CSV files in Vietnamese or English, running entirely on your own computer. Drop in a file, type what you need, and get a new Excel file back. The original file is never modified.

- **Private:** the AI model runs locally. Your data never leaves the machine.
- **One installer:** `llama-server` and the libraries it needs are bundled. No Python, Node.js or Ollama required.
- **Works offline:** the AI model (Gemma 4 E4B, 5 GB) is downloaded once on first launch. The download resumes if interrupted and is verified with SHA-256.

The interface is available in Vietnamese (default) and English. Switch in **Settings** (**Cài đặt**), or at the top of the setup screen on first launch.

## Download

Get the latest version from the [Releases page](https://github.com/uncle3dev/asksheet/releases/latest).

| Platform | File |
| --- | --- |
| macOS 13.3+ (Apple Silicon) | `AskSheet_<version>_aarch64.dmg` |
| Windows 10/11 (64-bit) | `AskSheet_<version>_x64-setup.exe` or `.msi` |

16 GB of RAM is recommended.

The installers are not signed with a paid certificate, so the system warns you the first time:

- **macOS:** open the app, click **Done**, then go to **System Settings → Privacy & Security** and click **Open Anyway**.
- **Windows:** click **More info → Run anyway**.

### Computers without internet access

Place the `.gguf` model file next to the app (or in a `models` subfolder), or choose **I already have a .gguf file** on the setup screen.

### Thinking mode

By default the AI thinks before it answers, which is slower but more careful. Turn it off under **Settings → AI model** for faster answers.

### Using a different model

Choose another `.gguf` file under **Settings → AI model**. AskSheet is tested with Gemma 4 E4B (Q4_K_M); other models may be less accurate or need more memory.

## Supported files

- **Excel:** `.xlsx`, `.xls`, `.xlsm`, `.xlsb`
- **CSV:** the encoding, delimiter, number style (`1.234,5` or `1,234.5`) and date order are detected automatically. Codes such as `0012` and phone numbers stay as text.

Results are always saved as a new `.xlsx` file.

## Development

You need Rust, Node.js 22.12 or later (`.node-version` pins 24), and your platform's build tools:

- **macOS:** Xcode Command Line Tools
- **Windows:** Visual Studio Build Tools

```bash
npm ci
npm run app:dev     # downloads llama-server, then starts the app
npm run app:build   # builds an installer for the current platform
```

The first build takes several minutes because DuckDB is compiled from source.

### Tests

```bash
npm test
cargo test --manifest-path src-tauri/Cargo.toml
```

To check accuracy against the real model, start `llama-server` on port 8099 with the model and `--ctx-size 9216 --reasoning-budget 1024` first:

```bash
ASKSHEET_LLM_PORT=8099 cargo test --manifest-path src-tauri/Cargo.toml live_model -- --ignored --nocapture
```

Set `ASKSHEET_THINKING=off` to test with thinking turned off.

### Project structure

```
src/                    Vue 3 interface
  i18n/                 All interface text (vi.ts, en.ts)
  composables/          useChat, useFileContext, useSidecarStatus...
  components/
src-tauri/
  src/engine.rs         llama-server lifecycle
  src/model.rs          Finds, downloads and verifies the model
  src/excel.rs          Reads and writes Excel files
  src/csv_file.rs       Reads CSV files
  src/db.rs             DuckDB, safe column names, SQL checks
  src/llm.rs            Prompts and model calls
  src/analysis.rs       Computed summaries for analysis requests
  src/pipeline.rs       Question → SQL → one automatic repair → new file
  src/commands.rs       Commands called by the interface
scripts/fetch-sidecar.mjs    Downloads llama-server (pinned version and SHA-256)
.github/workflows/build.yml  Tests, builds for macOS and Windows, tag and release
```

## Releases

Every push to `main` runs the tests, builds the macOS and Windows installers, then creates a tag and a public release. If either platform fails, nothing is released. Pull requests are only tested and built.

The version is the `<major>.<minor>` from `package.json` plus the workflow run number, for example `v0.1.27`. To move to `0.2.x`, change `version` in `package.json`. To push without releasing, add `[skip ci]` to the commit message.

## Third-party components

The installers include `llama-server` from [llama.cpp](https://github.com/ggml-org/llama.cpp) (MIT, license text included). The AI model is Google's [Gemma 4 E4B](https://huggingface.co/google/gemma-4-E4B-it) (Apache 2.0). The app downloads the [Q4_K_M version](https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF) (4.98 GB) published by Unsloth on Hugging Face; it is not included in the installers.
