# Privacy

Last updated: 2026-12-22. This applies to Bootleg Toolbox 0.1.11 and later, and to the
development version on `main`; a point that differs between them says so.

## Summary

Bootleg Toolbox runs on your computer. It has no account, no telemetry, no analytics and
no crash reporting. It connects to the internet in two cases only, and only if you ask for
it or turn it on:

- the **update check** (github.com), off by default;
- **setlist.fm searches** (api.setlist.fm), only with your own setlist.fm API key.

Your audio files, file names, folder paths, checksums, logs and settings are never sent
anywhere. Only when you start a setlist.fm search does anything about a show leave your
computer: its artist and date, read from its info file, its folder name or its tags, or
typed by you in the Tag and rename window, go to setlist.fm. The program does not contact
BitTorrent trackers: the torrents it makes are files on your disk.

## Connections

Both connections use HTTPS, with certificates checked by your operating system. Redirects
are not followed, so nothing is sent to any other server than the one named below.

### Update check: github.com

- **When:** Help > Check for updates; at startup only if Settings > "Check for a new version
  at startup" is ticked (off by default); `--cli check-update`.
- **What is sent:** one request for
  `https://github.com/bootleg-toolbox-group/bootleg-toolbox/releases/latest`, with the
  header `User-Agent: bootleg-toolbox/<version>` and standard HTTP headers. No cookie,
  account, token or identifier.
- **What GitHub sees:** like any connection, your IP address and the time of the request,
  besides the program's name and version.

### setlist.fm: api.setlist.fm

- **When:** Edit > Get setlist from setlist.fm, the setlist.fm button of the Tag and rename
  window, `--cli setlist`. Never without an API key.
- **What is sent:** requests to `https://api.setlist.fm/rest/1.0/search/setlists` with the
  artist name, the date of the show and a page number; your API key in the `x-api-key`
  header; `User-Agent: bootleg-toolbox/<version>`; `Accept-Language: en`. At most one
  request per second, up to 5 pages per show, retried up to 3 times after an error.
- **What setlist.fm sees:** your IP address, your API key (which is tied to your setlist.fm
  account), and the artists and dates you search.
- The answers are kept in memory until the program closes, never written to disk except
  as the setlist text file or tags you choose to write.

### Links opened in your web browser

Three links open in your browser when you click them: "Download version …" (the release
page on GitHub), "Get a free key" (setlist.fm's API page) and "setlist.fm" next to a search
result (the page of that setlist, whose address comes from setlist.fm). The program itself
sends nothing; the visit follows your browser's own settings.

## Services that receive data

| Service | Operator | Privacy policy |
|---|---|---|
| GitHub (update check, release page) | GitHub, Inc. | <https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement> |
| setlist.fm (setlist searches) | Live Nation Entertainment, Inc. (named in its [terms of use](https://www.setlist.fm/help/terms)) | <https://www.setlist.fm/help/privacy> |

What these services keep, and for how long, is set by their own policies, not by this
program: the Bootleg Toolbox project has no access to it. The Bootleg Toolbox project itself
receives none of this data. To ask for deletion, contact them.

## Credentials

### setlist.fm API key

- **Where:** in the settings file, `app.ron`:
  - Linux: `$XDG_DATA_HOME/bootleg-toolbox/app.ron`, by default
    `~/.local/share/bootleg-toolbox/app.ron`;
  - Windows: `%APPDATA%\bootleg-toolbox\data\app.ron`.
- **Protection:** stored in **plain text**, not encrypted. It is protected only by the file
  permissions of your user account: anyone, or any program, that can read your user files
  can read it. The Settings field hides it on screen.
- **When it is written:** when you click Save in Settings, then each time the settings are
  saved again (while the program runs and when it closes). "Reset to defaults" keeps it.
- **Deleting it:** Settings > setlist.fm, empty the API key field, Save: the settings file
  is rewritten without it. Or delete `app.ron` while the program is closed (all settings go
  back to their defaults).
- **Logs and messages:** the key is not written to the log or to error messages.
- **If your key may have leaked:** delete it from the program as above, then see your
  setlist.fm account's API page (<https://www.setlist.fm/settings/api>, sign-in needed);
  setlist.fm's public pages do not say whether a key can be renewed or revoked there, so if
  that page does not offer it, contact setlist.fm.
- **Command line:** `--cli setlist` reads the key from the `BT_SETLISTFM_KEY` environment
  variable for that run only; the program does not write it to disk (your shell may keep
  it in its history).

### Tracker announce URLs and passkeys

The default announce URLs (DIME, The Traders' Den) hold no passkey. If you type a personal
announce URL with a passkey in Settings, it is stored in plain text in `app.ron`, like the
API key, and written into each `.torrent` the program makes for that tracker. It is not
sent anywhere by the program. "Check against torrent" shows only the tracker's host name.

Versions up to 0.2.2: when a tracker added in Settings has no name, the error message in
the log shows its full announce URL, passkey included. This is fixed in the next version,
which shows only the tracker's host name. The log stays on screen and goes to a file only if
you choose Save log; read a log before you share it.

## Data kept on your computer

| Data | Where | How long | How to delete |
|---|---|---|---|
| Settings (options, folders you chose, window size and position, API key, announce URLs) | `app.ron`, see above | Until you delete it | Delete the file, program closed |
| Undo journal of Tag and rename (and of Folder tags, development version): former tags, checksum files, former file and folder names with their paths | `undo` folder next to `app.ron` | Runs older than 30 days are deleted only when a new run starts | Delete the `undo` folder (undo is then lost) |
| Folder tag lists that could not be read, copied before they go back to their defaults (development version; the lists only, no other setting) | `folder-tags-unreadable.ron` next to `app.ron` | Until you delete it | Delete the file |
| Log | Memory only | Until the program closes | Written to a file only by Save log |
| Right-click menu entry (off by default) | Windows: registry, current user; Linux: `.desktop` files under `~/.local/share`, and the icon named in the next row | Until you untick the option | Untick it in Settings (on Linux the icon stays: see the next row) |
| Applications menu entry and icon (Linux only, made by Help > Add to the applications menu) | `~/.local/share/applications/bootleg-toolbox.desktop` and `~/.local/share/icons/hicolor/256x256/apps/bootleg-toolbox.png` (under `$XDG_DATA_HOME` if it is set) | Until you delete them | Delete both files: the program has no command to remove them |

There is no disk cache. Checksums, torrents, share cards, setlist files and converted files
are written where you ask, usually in or next to the show folder: they are yours.

Uninstalling does not delete this data. Deleting the program, or `winget uninstall` (even
with `--purge`, which removes only the package's own folder), leaves the settings file, the
API key and announce URLs in it, and the undo journal. To remove everything:

1. untick the right-click menu option in Settings, if you turned it on;
2. on Linux, delete the applications menu entry and the icon listed above, if they are there;
3. delete the program (or run `winget uninstall BootlegToolboxGroup.BootlegToolbox`);
4. delete its data folder, which holds `app.ron`, `undo` and any other file listed above:
   `~/.local/share/bootleg-toolbox` (or `$XDG_DATA_HOME/bootleg-toolbox`) on Linux,
   `%APPDATA%\bootleg-toolbox` on Windows.

## Your controls

- Leave the update check off, or use it only by hand from the Help menu.
- Leave the setlist.fm key empty: no setlist.fm request is ever made.
- Delete the key, the settings or the undo journal as described above.

## Changes

Changes to this policy are made in this file; its history is on GitHub.

## Contact

Questions: open an issue at <https://github.com/bootleg-toolbox-group/bootleg-toolbox/issues>.
Never post your API key or a passkey in an issue. Security problems: see
[SECURITY.md](SECURITY.md).
