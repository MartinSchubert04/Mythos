# Mythos

[![CI](https://github.com/MartinSchubert04/Mythos/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/MartinSchubert04/Mythos/actions/workflows/ci.yml)
[![Coverage](https://img.shields.io/endpoint?url=https://raw.githubusercontent.com/MartinSchubert04/Mythos/badges/coverage.json)](https://github.com/MartinSchubert04/Mythos/actions/workflows/coverage.yml)
[![Release](https://img.shields.io/github/v/release/MartinSchubert04/Mythos)](https://github.com/MartinSchubert04/Mythos/releases/latest)

A Stremio-like client for personal use. The server downloads the torrents Torrentio returns with
its own engine (librqbit) and streams the video to the clients over HTTP; if the browser doesn't
support the format, it converts it live with ffmpeg + NVENC. Login required, with an admin mode to
create users. The web, desktop and Android (Tauri 2) interfaces are identical.

Stack: Rust (axum) backend, Svelte 5 web UI, Tauri 2 for desktop and Android.

- [`docs/API.md`](docs/API.md): HTTP contract between the UI and the server
- [`deploy/README.md`](deploy/README.md): deployment on the server
- [`docs/mobile.md`](docs/mobile.md): Android app and TV
- [`docs/local-mode.md`](docs/local-mode.md): embedded server on desktop and Android
- [`docs/tizen.md`](docs/tizen.md): Samsung TV app
