# Move from Gameplay Time Tracker 2 to 3.0.0

GTT 3.0.0 can import the data of the old app, Gameplay Time Tracker 2.0.0 (called v2 in this guide).
GTT only reads the files of v2. It never changes them and never deletes them.

## Before you start

- Only data from **v2.0.0** works.
- If you use an older version, install [v2.0.0](https://github.com/PeterKelemen2/GameplayTimeTracker/releases/tag/v2.0.0) once.
  Start it, so that it converts your data. Then close it and import.
- Stop using v2 when you import. See [Import again](#import-again) for the reason.
- On Linux, v2 does not run. Copy the folder `<Documents>\Gameplay Time Tracker` from a Windows PC to your Linux PC.
  The folder holds `data.json` and `settings.json`.

## Import on Windows

1. Start GTT 3.0.0. The library shows a banner on Windows only.
   It shows when GTT finds the files of v2 in `<Documents>\Gameplay Time Tracker`.
   The banner says how many games and how much playtime GTT found.
2. Select **Import…**.
3. Read the dialog "Import Gameplay Time Tracker 2 data?".
   It shows the counts, each program with its arguments, and each save folder that the import adds.
   Select **Import** to continue. Select **Cancel** to stop.
4. Wait. GTT makes a backup of its own database first. Then it imports.
5. Read the summary. It lists what GTT imported and what GTT skipped, with the reason.
6. If v2 has a Startup shortcut, GTT asks: "Delete the shortcut that starts Gameplay Time Tracker 2 at login?"
   Select **Delete** to remove it. Select **Keep** to keep it.
   If you keep it, v2 still starts when you log in.

Select **Not now** on the banner to hide it for good. The banner also stays hidden after an import.
You can still import from Settings.

## Import from Settings

Use this way on Linux, or when the banner does not show.

1. Select **Settings** in the library. Go to **Settings → Data**.
2. In the part "Gameplay Time Tracker 2", select **Import from Gameplay Time Tracker 2…**.
3. Choose the folder that holds `data.json` and `settings.json`.
   On Windows, the picker starts in the folder where v2 keeps them.
   On Linux, choose the folder that you copied.
4. Continue as in steps 3 to 5 of the Windows steps.

GTT refuses a folder that is a link. It also refuses a network path on Windows.

## What GTT imports

- **Games.** Each game keeps its name.
- **Playtime.** Each game keeps its total playtime. The last session of v2 comes as a real session, with its date and length.
  The time before that session becomes "imported time". It has no date.
  It counts in the totals, and it does not show in the daily chart.
- **Program and arguments** (Windows only). GTT drops a path that it cannot use and lists it in the summary.
  The game still imports.
- **Tracking.** GTT makes a process matcher from the file name of the program. It counts new playtime with it.
- **Save backup settings.** See [Save backups](#save-backups).
- **Themes.** The themes named Dark and Light come as "Dark (v2)" and "Light (v2)".
  The theme that v2 used becomes the theme in use.
- **Settings.** The layout, the SteamGridDB image choice (now "Prefer SteamGridDB images for new games"),
  Performance Mode (now "Reduce motion"),
  Backup On Exit (now "Back up the database when GTT quits"),
  and Start with System (now "Start GTT when you log in").
  GTT imports Start with System only from the default folder on Windows.
- **The SteamGridDB API key.** GTT imports it only if GTT has no key yet. It keeps your key if you have one.

## What GTT does not import

- **Icons and hero images.** GTT gets new images in the background.
  With a SteamGridDB key, it uses SteamGridDB. Without a key, a game shows the default images until you choose one.
- **The SFTP settings of v2.** GTT does not import the host or the password.
  The password stays in `settings.json`, and GTT does not change that file.
  Delete it from the file if you do not need it.
- **The settings Quick Add and Saving Frequency.** GTT has no use for them.
- **On Linux:** programs and save folders. They are Windows paths. GTT imports the process matcher only.
  To start a game from GTT, add a launch config on its page. Use a launcher link (Steam, Heroic, Lutris and others)
  or the `.desktop` shortcut that Wine made. Choose each save folder by hand.

## Save backups

v2 copied the save folder of a game to a remote (SFTP) host after a session.
GTT 3.0.0 has no remote backup. It keeps **local snapshots** on your PC instead.

On Windows, GTT makes a save backup setting for each game that had a save folder in v2.

- The save folder stays the same, if it passes the checks of GTT.
  GTT refuses broad folders, such as your `Documents` folder. The summary lists each refused folder.
  Choose a narrower folder on the game page, in the Save backups part, with **Choose folder…**.
- If v2 had remote saving on, the automatic local snapshot is on.
- The minimum session length and the number of days to keep copies come from v2.
  GTT keeps automatic snapshots by age only, as v2 did.
- Copies that v2 put on your host stay there. GTT does not read them.

The import dialog lists every save folder before GTT writes anything.

## The first Play

GTT asks once before it starts an imported program.
Select **Play** on the game page. Read the dialog "Start this program?". Select **Start**.
GTT does not ask again for that program, until you change its launch config.
If the program moved, Play offers **Locate…**.

## Import again

You can run the import again from **Settings → Data**. The second run does not count playtime twice.

- A game that GTT imported before gets no new game, session or playtime. This includes a game that you deleted.
- GTT adds the save backup settings to such a game, only if the game has none. A game with settings keeps them.
- A game that is new in the files imports as on the first run.
- A theme whose name exists is skipped. A stored SteamGridDB key stays.

GTT knows a game by its name and by the playtime numbers in `data.json`. These numbers change when you play with v2.
On Windows, GTT then skips the game, because it starts the same program.
On Linux, GTT cannot tell, and it can import the game a second time.
So stop using v2 before you import.

## Remove v2

Do this only when the import is complete.

1. Close v2. Delete the folder where you unpacked it. v2.0.0 came as a `.7z` archive, so it has no installer.
2. If you chose **Keep** for the Startup shortcut, delete `Gameplay Time Tracker.lnk` from your Startup folder.
3. Keep `<Documents>\Gameplay Time Tracker` as a backup of the v2 data, or delete it when you are sure.
