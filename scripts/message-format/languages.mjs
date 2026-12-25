export {default as MarkdownIt} from "markdown-it";
import {common, createLowlight} from "lowlight";
import dockerfile from "highlight.js/lib/languages/dockerfile";
import powershell from "highlight.js/lib/languages/powershell";
import protobuf from "highlight.js/lib/languages/protobuf";
import nginx from "highlight.js/lib/languages/nginx";
import elixir from "highlight.js/lib/languages/elixir";
import dart from "highlight.js/lib/languages/dart";
import haskell from "highlight.js/lib/languages/haskell";
import scala from "highlight.js/lib/languages/scala";

let languages;
export function colors(language, text) {
  if (!languages) {
    languages = createLowlight({...common, dockerfile, powershell, protobuf, nginx, elixir, dart, haskell, scala});
    languages.registerAlias({bash:["sh","zsh","shell"], javascript:["jsx"], typescript:["tsx"], ini:["toml"]});
  }
  if (languages.registered(language)) return languages.highlight(language, text).children;
}
