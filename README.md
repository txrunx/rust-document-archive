# Rust Document Archive

Find any paper by the words in it: PDFs, photos and scans, read on your own computer. One small Rust program with a web dashboard and sign-in.

![Search for "workshop" with the found words marked](/docs/archive.jpg)

## What it does

- Keeps PDFs, photos and scans, and finds them by any word inside, also by the start of a word.
- Reads scanned pages and phone photos on your own computer. Nothing is sent to anyone.
- Fills in the date on the paper, and by your rules also who sent it, the type and tags.
- Takes files by upload, several at once, or by itself from a folder where a scanner saves them.
- Shows the first page, opens the original file, and notices when the same file is added twice.
- Hides private papers from viewers, and every new paper until someone has checked its details.
- Downloads the list as a spreadsheet, with the filters you chose.

It is inspired by Paperless-ngx and written from scratch.

## Switch on reading scans

PDFs that were made on a computer work right away. For scans and photos, an admin opens **Archive**, follows **Switch it on** and clicks **Download and switch on**. That fetches two files, 12 MB together, into the folder `models` next to your data.

Without internet, or if the download has changed, get `text-detection.onnx` and `text-recognition.onnx` from the [ocrs project](https://github.com/robertknight/ocrs), put them in that folder and restart the program.

The files are [Ocrs models](https://github.com/robertknight/ocrs-models), trained on the HierText dataset by Google Research and licensed under CC BY-SA 4.0. They aren't part of this repository.

Start the program with `cargo run --release`. Without `--release`, reading scans is many times slower.

## Let a scanner fill it

Set `folder` under `[archive]` in `client.toml` to a folder that your scanner can save to. New files are added within a minute and then moved to `added` inside that folder. Files that can't be used go to `not added`. Nothing is deleted.

## Know the limits

- Reading scans makes mistakes, mostly with single digits, small print and bad photos. Handwriting mostly doesn't work. Look at the paper before you rely on a number.
- It reads the Latin alphabet, best in English. Accents often get lost, so the search ignores them.
- The date is a guess: the first one in the text. Rules can miss a paper when a word was misread. That is why new papers wait for a check.
- Text in PDFs is only searched, not changed. It doesn't add a text layer to scans.
- Files can have up to 25 MB. In one PDF, up to 200 scanned pages are read.
- All papers are in one data file. Back it up every day, and test the backup.
- It isn't certified for keeping tax records. Some countries have rules for throwing away the paper. Ask an accountant first.
- Editors see all papers, private ones too. For strict privacy, run a separate copy for each group.
- It doesn't read emails or open Word files. Save them as PDF first.

## Run it on Windows

You need [Rust](https://rustup.rs) and nothing else. The first build downloads the right toolchain and takes a few minutes.

```powershell
cargo run --release
```

Open <http://127.0.0.1:8080> and create the admin account.

## Run it on Linux

The Linux build has not been tested yet. It needs a C compiler, `pkg-config` and the OpenSSL headers.

```sh
RUSTUP_TOOLCHAIN=stable cargo run --release
```

## Set it up for a client

1. Copy this repository.
2. Edit `client.toml`: name, colours, time zone, and which apps are on.
3. Replace `branding/logo.svg`.
4. Start it and create the admin account **before** the site is reachable from the internet. Until then, the first visitor could create it.
5. Put it behind a web server that provides HTTPS, pass on the original `Host` header, and set `secure_cookies = true`.

Back up the `data` folder while the program is stopped. It holds everything.

## Test it

```powershell
cargo test
```

The tests start the real server on a free port and use it like a browser would.

## More apps

This project is made from [rust-client-starter](https://github.com/txrunx/rust-client-starter), which has all apps together in one dashboard.
