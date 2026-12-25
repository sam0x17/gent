# Gent distribution notices

DuroSoft LLC owns the Gent client software and original documentation. The [BSD 3-Clause License](LICENSE) covers these works, including the build scripts. It permits modified versions and commercial distribution. Hosted services are available separately under the [Gent service terms](https://gent.link/terms).

## Marks and artwork

DuroSoft LLC reserves trademark rights in the Gent name, Inkling mascot and Classic top-hat logo, and copyright in the original artwork and its icon, tray and favicon variants. The software license does not grant rights in these assets.

You may reproduce the original artwork with an unmodified Gent client and show it in accurate screenshots, reviews and documentation about Gent. You may use the Gent name to identify the project or describe compatibility. Use your own branding for a fork or independent service and identify its operator. See the [trademark notice](https://gent.link/trademarks) for permission requests. Other product names and marks belong to their respective owners.

## Third-party material

Keep upstream copyright notices, license texts and attribution with any third-party material you redistribute. The public Noise test vector includes the Cacophony dedication and the MIT license for Snow in its [accompanying notice](crates/gent-crypto/src/authority/invitation/channel/nkpsk0-cacophony.NOTICE).

Gent Desktop embeds the Inter font and Lucide icons. Their [license notices](crates/gent-link/src/desktop/tauri/ui/licenses.txt) ship with the presenter.

Desktop also includes an offline Markdown and syntax highlighting bundle built with markdown-it, lowlight and highlight.js. The [third-party notices](crates/gent-link/src/desktop/tauri/ui/vendor/formatting-licenses.txt) ship with the presenter. The [build script](scripts/message-format/build.mjs) and its lockfile pin the bundle inputs.

Cargo.lock identifies the versions used by the Rust workspace. Each dependency supplies its own license or license files in its source package. Binary distributors must include the notices and other materials required by the components in their build.
