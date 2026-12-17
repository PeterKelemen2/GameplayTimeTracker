# Open questions

Each question here needs a decision before the milestone named in brackets. When a question is decided, move the
answer into the relevant document or ADR and delete the question from this list.

The Proton and Wine matching question is now a gate in the [roadmap](roadmap.md#m1-tracking-core), and S3 storage and
federation are in the [backlog](roadmap.md#backlog).

## A private backups root on Windows when other users can write to it [before M7]

On Unix the blob store's folders are `0700` and its files `0600`. On Windows they inherit the permissions of the
root. A root that the user chose on a drive or folder where other users can write (for example a folder in the root
of a second drive, whose default permissions let every authenticated user create files) lets another user put
files, links or junctions in `blobs/` between two operations. The core works through folder handles and never
follows a link there, but the other user could still read the save backups, or fill the store. Open points:

- whether the core sets a private DACL (the user, SYSTEM and Administrators only, without inheritance) on `blobs/`
  when it creates it, and on an existing `blobs/` at a root move
- whether a root move refuses, or warns about, a folder that other users can write to
- how this interacts with a backups root on FAT32 or exFAT, which has no permissions at all

## A view of deleted games, to restore their backups [before M6, or Backlog]

A soft-deleted game keeps its save backup config and its snapshots, and a replace import keeps every game that has
snapshots as a soft-deleted game ([ADR 0028]). The core can restore a deleted game's snapshot, but no view lists
deleted games, so the user cannot reach those backups. Open points:

- where the view lives (Settings → Data, or a filter in the library)
- whether it can undelete a game, and what happens to its matchers and launch configs, which a replace import deleted
- whether it can purge a game with its snapshots, and how that is confirmed (a native dialog, as for a snapshot delete)

[ADR 0028]: decisions/0028-save-snapshots-and-restore.md
