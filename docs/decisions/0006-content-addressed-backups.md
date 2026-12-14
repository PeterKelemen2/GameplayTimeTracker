# 0006: Save backups are content-addressed snapshots

**Status:** Accepted (2026-12-14)

## Context

v2 copied whole save folders to an SFTP host. The rewrite needs local backups, cloud upload with resume, integrity
checks, versioning and recovery from deletion. Many save folders change only a few files between sessions.

## Decision

- A snapshot is a manifest: a list of `(relative_path, sha256, size, mtime)` entries.
- File contents are stored once per unique SHA-256.
  - On desktop: a blob store on disk.
  - On cloud: deduplicated per user, never across users. Each blob has a server-generated storage key.
- Uploads send only the blobs the server does not have, then commit the manifest.

## Consequences

- Backups after the first one are fast and small. Integrity can be checked for free, because the hash is the address.
- Restore validates every path against traversal, and refuses to run while the game is running.
- Unreferenced blobs need garbage collection, both locally and on the cloud.
- Downloading a snapshot from the web UI needs a zip built on the fly. Single files can be served directly.
