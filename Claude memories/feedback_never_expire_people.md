---
name: never-expire-people
description: HARD — no record of a person or their device is ever dropped, hidden or skipped because of its age
metadata:
  type: feedback
---

Nothing that stands for a person or one of their devices (a phonebook record, an address, an identity, a contact) is deleted, hidden from a lookup, or left out because time passed.
Owner 2026-12-07, on learning the peer store skipped records unseen for 7 days: "DO NOT EVER DELETE SOMEONES BITCOINS", and "if they disappeared after a week I'd be RAGING PISSED".

**Why:** being off the grid for two weeks, or not opening Photon, must not make anyone vanish from anyone else's device; silence is not death. It is also the [[edges-not-timers]] rule: a newer signed record or a fleet removal replaces a record, a clock never does.

**How to apply:** no age filter on anything a person is found or reached thru; a count that means "answering now" reads live paths, not record age. State as of 2026-12-07: `cleanup_stale` deleted and `get_devices_for_handle` unfiltered; `PEER_EXPIRY_OSC` still filters `get_all_peers`, the counts and the phonebook digest (the digest is on the wire, so old builds would disagree with a changed one) — owner call pending on those and on the title count (owner: total peers belongs in About).
