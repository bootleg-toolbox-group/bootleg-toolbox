# Bootleg Toolbox 0.2.1: what changed, in detail

Everything below is compared with **0.2.0**. No analysis changed: Lossless?, Speed?, the checksums and the conversions give the same
results as in 0.2.0.

## Highlights

- **The list is easier to read**: lengths as clock times, format badges by family, one tooltip per name, the length of the selection.
- **MOV and M4V videos** are read like MP4.
- **The share card keeps long names whole**, and points to bootlegtoolbox.com.

## What you will notice

### The list
- **Lengths** read as clock times: m:ss, and h:mm:ss from an hour, on shows, discs (their subtotal) and tracks, aligned to the right.
  The exact value is in the tooltip.
- **Format badges** are coloured by family (lossless, lossy, video), with the bit depth and rate next to them ("16/44.1"; hi-res in
  violet). A show whose tracks differ gets a "Mixed" badge; a track shows its resolution only when it differs from its show's.
- **One tooltip per name**: the full name in bold, the path under it. The show row gives its number of tracks.
- **The status bar** gives the length of the selection, flagged when it is over 80 minutes (more than a CD holds).
- The **Bits** and **Rate** columns are hidden by default (the Format column gives them). Tick them in the View menu, or right-click
  a column header; a choice you made is kept.

### Video files
- **MOV and M4V** files are read like MP4: Details, Media info, and Extract audio (lossless audio to a verified FLAC, lossy audio as
  its own stream). The file dialog and the welcome screen list them. An old MOV without an `ftyp` atom is refused.

### Share card
- **Long names stay whole.** The title gets a smaller font, down to a size that stays easy to read, then goes on two lines; the
  date and place line does the same. An ellipsis is only used for really long names (well over 100 characters). The text never runs
  under the cassette or the spectrogram, and the checks close up so the last one stays clear of the footer. A short name gives the
  same card as in 0.2.0.
- **The cassette label** is written with the card's font when the handwriting font lacks the script (Greek, for example), instead
  of empty boxes.
- **The footer** points to **bootlegtoolbox.com**.

## Under the hood

- **Minimum Rust version: 1.97.1** for those who build from source (a stable release of at most about six months ago, raised when a
  dependency needs it). The CI now builds with that exact version, so a dependency that needs a newer Rust is caught at once.
- **Dependencies**: wavicle 0.2.0 (WavPack decoding identical on the test files; its licence is now MPL-2.0, shown in About and
  THIRD-PARTY.md), trash 5.4.0 (jiff replaces chrono, which removes a "no longer maintained" advisory), url 2.5.9 (RUSTSEC-2026-0592,
  in code the program never calls), and patch updates (crc32fast, regex, ureq, pin-project-lite).
- **CI**: GitHub Actions updates (pinned by SHA), Dependabot runs monthly with grouped updates.
- A saved setting that this version does not know is ignored when the settings load (now covered by a test).

## Known limits

- **Chinese, Japanese and Korean text shows as empty boxes**, on the share card (title, date and place, cassette label) and in the
  list (show and file names). The built-in fonts cover Latin, Greek and Cyrillic only. Files with such names are read, checked and
  converted normally: only their display is affected. Other scripts without a built-in font (Arabic, Hebrew, Thai…) are likely
  affected the same way.
- The limits listed for 0.2.0 still apply (Lossless?: patched concerts with a short lossy piece, MiniDisc, denoised sources, slow
  searches; the "Open in Bootleg Toolbox" entry in the classic menu of recent Windows 11).

## Updating

- Settings are kept. If you never chose the columns, Bits and Rate are now hidden; tick them in the View menu (or right-click a
  column header) to bring them back.
