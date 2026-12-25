// Updating the checked-in Desktop bundle is optional. From a scratch copy
// of this folder, run npm ci --ignore-scripts, then npm run build -- OUT.
// Point OUT at crates/gent-link/src/desktop/tauri/ui/vendor.
import { build } from "esbuild";
import { mkdir, readdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";

const out = process.argv[2] || "../../crates/gent-link/src/desktop/tauri/ui/vendor";
await mkdir(out, {recursive:true});
const result = await build({
  entryPoints: ["languages.mjs"],
  bundle: true,
  metafile: true,
  minify: true,
  legalComments: "inline",
  format: "iife",
  globalName: "gentFormatting",
  target: ["safari16", "chrome110"],
  // Keep literal whitespace in syntax grammars escaped across source lines.
  supported: {"template-literal":false},
  banner: {js: "// Bundled offline by scripts/message-format/build.mjs. See formatting-licenses.txt."},
  outfile: join(out, "formatting.js"),
});

const names = new Set();
for (const file of Object.keys(result.metafile.inputs)) {
  if (file.startsWith("node_modules/")) names.add(file.split("/")[1]);
}
const notices = [];
for (const name of [...names].sort()) {
  const root = join("node_modules", name);
  const license = (await readdir(root)).find(path => /^license\b/i.test(path));
  if (!license) throw Error("Missing license for " + name);
  const {version} = JSON.parse(await readFile(join(root,"package.json"),"utf8"));
  const notice = await readFile(join(root,license),"utf8");
  notices.push(name + " " + version + "\n\n" + notice.trimEnd().replace(/[ \t]+$/gm,"") + "\n");
}
await writeFile(join(out, "formatting-licenses.txt"), notices.join("\n"));
