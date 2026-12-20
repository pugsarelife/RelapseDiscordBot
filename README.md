<div align="center">

<img src="assets/logo.svg" width="96" alt="Relapse logo">

# Relapse Bot

The official management bot for the Relapse Discord server.

[![CI](https://img.shields.io/github/actions/workflow/status/pugsarelife/RelapseDiscordBot/ci.yml?branch=main&style=for-the-badge&label=CI&labelColor=0d1117&color=0266ff)](https://github.com/pugsarelife/RelapseDiscordBot/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-0266ff?style=for-the-badge&logo=rust&logoColor=white)](https://www.rust-lang.org)
[![poise](https://img.shields.io/badge/poise-0266ff?style=for-the-badge&logo=discord&logoColor=white)](https://github.com/serenity-rs/poise)

</div>

## Development

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Work happens on short-lived branches merged into `main` by pull request.
Commit messages follow [Conventional Commits](https://www.conventionalcommits.org).
