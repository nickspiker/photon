#!/bin/bash
# Tool for the core/view split (stage 1, memory project_core_view_split; deleted when the split is done): rewrite every `self.NAME` (the dot may sit on the next line) to `self.core.NAME` across the app module.
for n in "$@"; do
    perl -0pi -e "s{\\bself(\\s*)\\.(\\s*)$n\\b}{self\$1.core\$1.\$2$n}g; s{self(\\s*)\\.core\\1\\.core\\b}{self\$1.core}g" src/ui/photon_app.rs src/ui/photon_app/*.rs src/ui/photon_app/driver/*.rs
done
