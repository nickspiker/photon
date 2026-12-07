#!/bin/bash
# Tool for the core/view split (stage 1, memory project_core_view_split; deleted when the split is done): rewrite every `self.NAME` (the dot may sit on the next line), and the test rig's `r.app.NAME`, to the `.core.NAME` path across the app module. Safe to run twice. Any other holder of a PhotonApp (`app.NAME` in era.rs and lifeline.rs) is fixed by hand: a bare `app` is often another type.
for n in "$@"; do
    perl -0pi -e "s{\\bself(\\s*)\\.(\\s*)$n\\b}{self\$1.core\$1.\$2$n}g; s{\\br\\.app\\.$n\\b}{r.app.core.$n}g; s{\\b(self|app)(\\s*)\\.core\\2\\.core\\b}{\$1\$2.core}g" src/ui/photon_app.rs src/ui/photon_app/*.rs src/ui/photon_app/driver/*.rs
done
