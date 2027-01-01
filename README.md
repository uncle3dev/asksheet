<p align="center">
  <img src="src-tauri/app-icon.svg" width="140" alt="AskSheet icon">
</p>

<h1 align="center">AskSheet</h1>

A desktop app that answers questions about your Excel and CSV files in Vietnamese or English, using an AI model that runs on your own computer. Drop in a file and type what you need. Questions are answered in the chat, and requests for data come back as a new Excel file. The original file is never modified.

- **Private:** the AI model runs locally and your data never leaves the machine, unless you choose to [use a model through an API](#using-a-model-through-an-api).
- **One installer:** `llama-server` and the libraries it needs are bundled. No Python, Node.js or Ollama required.
- **Knows when a file is not needed:** a question gets an answer and a few comments next to the figures, with an **Export to Excel** button if you want a file, with plain figures or with [working formulas](#figures-or-formulas). The app calculates every figure; sentences containing a number that is not in the result are dropped.
- **Handles large workbooks:** when a workbook has too many sheets for the AI to read at once, it first picks the sheets it needs and tells you which ones it used.
- **Works offline:** the AI model (Gemma 4 E4B, 5 GB) is downloaded once on first launch. The download resumes if interrupted and is verified with SHA-256.

![AskSheet answering "Total revenue in December by branch" with a table, a new Excel file and the SQL it ran](docs/images/answer.png)

The interface is available in Vietnamese (default) and English. Switch in **Settings** (**Cài đặt**), or at the top of the setup screen on first launch.

## Screenshots

The files shown contain made-up data.

| Start with a file | Ask for an analysis |
| --- | --- |
| ![Start screen with a file selected and sample requests](docs/images/start.png) | ![Analysis tables by measure, branch and product](docs/images/analysis.png) |

## Download

Get the latest version from the [Releases page](https://github.com/uncle3dev/asksheet/releases/latest).

| Platform | File |
| --- | --- |
| Windows 10/11 (64-bit) | `AskSheet_<version>_x64-setup.exe` or `.msi` |

16 GB of RAM is recommended.

There is no ready-made macOS installer. On a Mac with Apple silicon, [build the app from source](#development).

The installers are not signed with a paid certificate, so Windows warns you the first time. Click **More info → Run anyway**.

### Updates

The app checks this repository's releases when it starts and every six hours. When there is a new version, click **Update**: the app downloads it, verifies its signature, installs it and reopens. Your chats and the AI model are kept. You can also check under **Settings**. The check sends nothing about you or your files.

Version 0.1.6 and earlier cannot update themselves, so install a newer version over them once from the [Releases page](https://github.com/uncle3dev/asksheet/releases/latest).

### Computers without internet access

Place the `.gguf` model file next to the app (or in a `models` subfolder), or choose **I already have a .gguf file** on the setup screen.

### Thinking mode

The AI can think before it answers, which takes much longer. This is off by default. Turn it on with the **Thinking** button below the chat box or under **Settings → AI model**.

### Speed

The AI uses your graphics card (GPU) when it can, including the one built into Intel and AMD laptop processors. If the GPU fails, the app switches to the CPU by itself.

**Settings → AI model** shows what the AI runs on. **Measure speed** tests it, and **Copy report** copies the details for a bug report: the app version, your hardware, the speed and any AI error. The report contains no questions or data from your files.

The AI starts reading the structure of a file (sheet names, column names and a few sample rows) as soon as you add it, while you type. It remembers what it read, so the next questions start sooner too.

### Uninstalling

Uninstalling the app on Windows also deletes the downloaded AI model, the cache, your chats, the settings and the saved API key. Your Excel files stay, including the ones the app created. Updating deletes nothing.

### Changing the file

Each chat answers from the file you added, until you choose another one: click the file name in the message box, or drop a new file into the window. To ask about a result, choose the Excel file the app created.

### Type of result

Choose below the chat box:

- **Automatic** (default): the AI decides whether to answer in the chat or create a file.
- **Analysis only:** never creates a file. You can still click **Export to Excel**.
- **Analysis + file:** comments in the chat and creates an Excel file every time.

### Figures or formulas

Next to **Export to Excel**, choose what the new file contains:

- **Figures only** (default): the calculated figures.
- **With formulas → Copy the data sheet:** the new file includes a copy of the data sheet, and the table is made of formulas that read it. Conditions such as "over 30 days" sit in their own cells, so you can change them. Profit (price minus cost) and amounts (quantity times price) are written as formulas too.
- **With formulas → Link to the original file:** the formulas read the original workbook. Change the original, then click **Update** in Excel. Do not rename or move it. Linking needs an Excel file as the source; otherwise the app copies the data instead.

The app checks every formula against its own result before saving. If a calculation cannot be written as a correct formula, the file contains the figures only and the app says so.

### Using a model through an API

Under **Settings → AI model → Through an API**, enter the base URL and API key of any provider with an OpenAI-style API, get its list of models and choose one. A server on your own computer, such as LM Studio, needs no key. You can also do this on the setup screen instead of downloading the 5 GB model. The AI on your computer is shut down while an API model is in use.

The app then sends your questions, sheet and column names, a few sample rows, the values of category columns and the result tables to that provider. The Excel file itself is not sent, and calculations still run on your computer. The key is kept in the password store of your operating system. The provider charges you by the amount of text, shown in tokens under each answer.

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

Set `ASKSHEET_THINKING=on` to test with thinking turned on. To score a model on a larger made-up workbook, run `benchmark` instead of `live_model`. To test a model through an API, set `ASKSHEET_API_URL`, `ASKSHEET_API_KEY` and `ASKSHEET_API_MODEL` instead of `ASKSHEET_LLM_PORT`.

### Project structure

```
src/                    Vue 3 interface
  i18n/                 All interface text (vi.ts, en.ts)
  composables/          useChat, useFileContext, useSidecarStatus...
  components/
src-tauri/
  src/engine.rs         llama-server lifecycle
  src/diagnostics.rs    GPU or CPU, speed and the support report
  src/model.rs          Finds, downloads and verifies the model
  src/provider.rs       Models through an API: address, key and model list
  src/excel.rs          Reads Excel files
  src/csv_file.rs       Reads CSV files
  src/db.rs             DuckDB, safe column names, SQL checks
  src/llm.rs            Prompts and model calls
  src/analysis.rs       Computed summaries for analysis requests
  src/sheets.rs         Picks the sheets to use in large workbooks
  src/spec.rs           Understands the generated SQL
  src/guard.rs          Checks the SQL against the question
  src/report.rs         Lays out grouped and cross-tab reports
  src/export.rs         Writes the result to a new Excel file
  src/formula.rs        Turns a result into Excel formulas and checks them
  src/external.rs       Links a new file to the original workbook
  src/delivery.rs       Answer in the chat or create a file
  src/pipeline.rs       Question → SQL → one automatic repair → answer or new file
  src/update.rs         Finds, downloads and installs new versions
  src/commands.rs       Commands called by the interface
  windows/              What the uninstallers delete
scripts/fetch-sidecar.mjs    Downloads llama-server (pinned version and SHA-256)
scripts/update-manifest.sh   Signs the installers and writes latest.json
.github/workflows/build.yml  Tests, builds for Windows, tag and release
```

## Releases

Every push to `main` runs the tests, builds the Windows installers, then creates a tag and a public release. If any step fails, nothing is released. Pull requests are only tested and built.

The version is the `<major>.<minor>` from `package.json` plus the workflow run number, for example `v0.1.27`. To move to `0.2.x`, change `version` in `package.json`. To push without releasing, add `[skip ci]` to the commit message.

The release notes list every commit since the previous release, so write commit titles that make sense to users. The app shows the same list when it offers the update.

### In-app updates

The app only installs updates signed with the private key that matches `plugins.updater.pubkey` in `src-tauri/tauri.conf.json`. The release job needs that key as the repository secret `TAURI_SIGNING_PRIVATE_KEY` (and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` if it has a password); without it, the installers are still released but without the update files.

To publish from a fork, create your own key pair, put the public key in `pubkey`, replace `endpoints` and add the secret:

```bash
npm run tauri signer generate -- -w ~/.tauri/asksheet.key
```

Back up the private key. If it is lost, installed copies cannot be updated any more and users have to download the next version themselves.

## License

AskSheet is source-available under the [MIT License with the Commons Clause](LICENSE).

- **You can** use, fork, modify and share it for free, including inside a company, as long as you keep the license notice.
- **You cannot** sell it, or sell a product or service whose value comes mainly from it.

The components below keep their own licenses.

## Third-party components

The installers include `llama-server` from [llama.cpp](https://github.com/ggml-org/llama.cpp) (MIT, license text included). The AI model is Google's [Gemma 4 E4B](https://huggingface.co/google/gemma-4-E4B-it) (Apache 2.0). The app downloads the [Q4_K_M version](https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF) (4.98 GB) published by Unsloth on Hugging Face; it is not included in the installers.
