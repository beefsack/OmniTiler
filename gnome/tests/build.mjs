// Test bundler: production GJS specifiers (gi://*, resource://*)
// alias to the Node shims under tests/gjs so the real extension
// entrypoint can load offline. The production bundle tooling
// (package.json "build") keeps them external.
import { build } from "esbuild";
import { readdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const alias = new Map([
    ["gi://Gio", join(here, "gjs/Gio.ts")],
    ["gi://GioUnix", join(here, "gjs/GioUnix.ts")],
    ["gi://Gtk?version=4.0", join(here, "gjs/Gtk.ts")],
    ["gi://Adw?version=1", join(here, "gjs/Adw.ts")],
    ["resource:///org/gnome/Shell/Extensions/js/extensions/prefs.js", join(here, "gjs/extensionPrefs.ts")],
    ["gi://GLib", join(here, "gjs/GLib.ts")],
    ["gi://Meta", join(here, "gjs/Meta.ts")],
    ["gi://Mtk", join(here, "gjs/Mtk.ts")],
    ["gi://Clutter", join(here, "gjs/Clutter.ts")],
    ["gi://Shell", join(here, "gjs/Shell.ts")],
    ["gi://St", join(here, "gjs/St.ts")],
    ["resource:///org/gnome/shell/ui/panelMenu.js", join(here, "gjs/panelMenu.ts")],
    ["resource:///org/gnome/shell/ui/popupMenu.js", join(here, "gjs/popupMenu.ts")],
    ["resource:///org/gnome/shell/ui/main.js", join(here, "gjs/main.ts")],
    ["resource:///org/gnome/shell/extensions/extension.js", join(here, "gjs/extension.ts")],
]);

const gjsShim = {
    name: "gjs-shim",
    setup(b) {
        b.onResolve({ filter: /^(gi|resource):\/\// }, (args) => {
            const path = alias.get(args.path);
            return path === undefined ? undefined : { path };
        });
    },
};

const entryPoints = readdirSync(here)
    .filter((name) => name.endsWith(".test.ts"))
    .map((name) => join(here, name));

await build({
    entryPoints,
    bundle: true,
    platform: "node",
    format: "cjs",
    target: "es2022",
    outdir: join(here, "../dist/tests"),
    plugins: [gjsShim],
});
