# Bootleg Toolbox 0.2.2: what changed, in detail

Everything below is compared with **0.2.1**. Only Get setlist from setlist.fm changed: the analyses, the checksums, the
conversions and the rest give the same results as in 0.2.1.

## setlist.fm

- **A band written another way is found.** setlist.fm often spells a band differently from the info file or the tags:
  "Tom Petty & The Heartbreakers" there is "Tom Petty and the Heartbreakers" on setlist.fm. setlist.fm found the show, but
  0.2.1 set its answer aside and said "Not on setlist.fm", because the two names had to match letter for letter. The
  names are now compared word for word:
  - "&", "+" and "and" count the same ("Tom Petty & The Heartbreakers" = "Tom Petty and the Heartbreakers");
  - "The" in front is optional ("The Who" = "Who");
  - accents, case and punctuation do not count ("Motörhead" = "Motorhead", "Guns N' Roses" = "Guns N’ Roses").
- **Every other word must still be there, in the same order**, so different bands stay apart: "Crosby, Stills & Nash" is not
  "Crosby, Stills, Nash & Young", and "Tom Petty" is not "Tom Petty and the Heartbreakers".
- **A setlist file already written under setlist.fm's spelling is recognised.** Asking again for a show whose setlist file
  is in its folder no longer sends a request or writes the file again: the show reads "Setlist file there already".
- When setlist.fm has several shows of the band that day, the one at the place named in the folder or the info file is
  chosen, as before.

## Known limits

- The limits listed for 0.2.1 still apply (Chinese, Japanese and Korean text shows as empty boxes; the Lossless? limits of
  0.2.0; the "Open in Bootleg Toolbox" entry in the classic menu of recent Windows 11).

## Updating

- Settings are kept, including your setlist.fm key. Shows that came back "Not on setlist.fm" because of the band's
  spelling can be asked again (Edit > Get setlist from setlist.fm).
