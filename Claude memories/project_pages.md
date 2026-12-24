---
name: project-pages
description: "2026-12-24 vsf::page (VSF's written document) + Markdown read in one way; Photon asks page-or-file on a .md attach and draws pages in the reader; BUILT, never seen on a screen"
metadata:
  type: project
---

**Built 2026-12-24 on the owner's word ("Go"), vsf b16629b + 8e24097, photon 1155c440.**
The owner's steer, verbatim: kinds are "a dict key/ascii label and then putting x for text", never numbers; and "this is how it should be built, not how it's currently built".

- `vsf::page`: a block's kind is its SECTION NAME (paragraph, heading, bullet, numbered, task, code, rule, row, image); words are `run` sections (text `x`, style bit mask, link `nu`); depths count from 0 and are absent where they do not apply; a numbered list's first item carries the number it began at. Unknown block names are kept (`Kind::Other`), never written.
- `markdown` feature: `from_markdown` over pulldown-cmark, one way only (Rule -1: no Markdown writer). Raw HTML stays literal; a picture is a block only when the caller holds its bytes.
- Photon `ui/photon_app/page.rs`: a `.md` attach of up to 1 MiB is held, shown in the reader as a page, three pills (Back sends nothing, send as page = `<stem>.vsf`, send as file). docs/attachments.md "Pages".

**My calls the owner has not confirmed:** the name `page` (I first proposed `text`; vsf already has a `text` feature); the page REPLACES the file when chosen, with the original's hash in `source`; images by web address stay links, never fetched; no new AttachKind (a page rides as Document and is told by parsing).

**Open:** never run on a screen; links do not open; pictures show their words only; tables are equal columns; the 15 translations of the two pills are mine, unreviewed.
