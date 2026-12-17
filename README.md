# Gameplay Time Tracker

> **This branch is a full rewrite, built in milestones, and not released yet.** The current stable release is
> [v2.0.0](../../releases/tag/v2.0.0), a Windows app built with C# and WPF. Its source and documentation are on the
> `v2.0.0` tag.

Gameplay Time Tracker records how long you play each game, launches your games, and backs up their save files.

The rewrite has two parts:

- **GTT Desktop** (Windows and Linux; Tauri, Rust, Vue 3):
  - automatic playtime tracking with a full session history and stats
  - game launcher
  - SteamGridDB artwork
  - a theme engine where every surface can be customized
  - local save backups
  - JSON export and import, and a database backup on exit
  - import of your v2 data
- **GTT Cloud** (optional, self-hosted Docker image; Rust, Postgres, Vue 3):
  - sync of sessions and save backups between your PCs
  - a web UI with user roles
  - "now playing" for friends on the same server, with private sessions
  - a shared SteamGridDB proxy, so users do not need their own API key

Design documents and the roadmap: [docs/](docs/README.md).

## License

This project is licensed under the [GNU General Public License v3.0](https://www.gnu.org/licenses/gpl-3.0.html).
See [LICENSE](LICENSE) for details.
