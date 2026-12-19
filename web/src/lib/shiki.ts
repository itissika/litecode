import { createHighlighterCore, type HighlighterCore, type LanguageInput } from "shiki/core";
import { createJavaScriptRegexEngine } from "shiki/engine/javascript";
import darkPlus from "shiki/themes/dark-plus.mjs";
import minLight from "shiki/themes/min-light.mjs";

export { SHIKI_THEME_DARK, SHIKI_THEME_LIGHT } from "../theme/shiki";

const LANG_ALIASES: Record<string, string> = {
  ts: "typescript",
  tsx: "tsx",
  js: "javascript",
  jsx: "jsx",
  sh: "bash",
  zsh: "bash",
  shell: "bash",
  yml: "yaml",
  md: "markdown",
  mdx: "markdown",
  rs: "rust",
  py: "python",
  rb: "ruby",
  cs: "csharp",
  "c#": "csharp",
  "c++": "cpp",
  cc: "cpp",
  cxx: "cpp",
  h: "c",
  hpp: "cpp",
  kt: "kotlin",
  kts: "kotlin",
  golang: "go",
  dockerfile: "docker",
  gql: "graphql",
  env: "dotenv",
  vuejs: "vue",
  sveltejs: "svelte",
  prisma: "graphql",
  shader: "shaderlab",
};

export function normalizeLang(raw: string): string {
  const lang = raw.toLowerCase();
  return LANG_ALIASES[lang] ?? lang;
}

const LANG_LOADERS: Record<string, () => Promise<LanguageInput>> = {
  astro: () => import("shiki/langs/astro.mjs"),
  bash: () => import("shiki/langs/bash.mjs"),
  c: () => import("shiki/langs/c.mjs"),
  cpp: () => import("shiki/langs/cpp.mjs"),
  csharp: () => import("shiki/langs/csharp.mjs"),
  css: () => import("shiki/langs/css.mjs"),
  diff: () => import("shiki/langs/diff.mjs"),
  docker: () => import("shiki/langs/docker.mjs"),
  dotenv: () => import("shiki/langs/dotenv.mjs"),
  elixir: () => import("shiki/langs/elixir.mjs"),
  go: () => import("shiki/langs/go.mjs"),
  graphql: () => import("shiki/langs/graphql.mjs"),
  hlsl: () => import("shiki/langs/hlsl.mjs"),
  html: () => import("shiki/langs/html.mjs"),
  ini: () => import("shiki/langs/ini.mjs"),
  java: () => import("shiki/langs/java.mjs"),
  javascript: () => import("shiki/langs/javascript.mjs"),
  json: () => import("shiki/langs/json.mjs"),
  jsonc: () => import("shiki/langs/jsonc.mjs"),
  jsx: () => import("shiki/langs/jsx.mjs"),
  kotlin: () => import("shiki/langs/kotlin.mjs"),
  lua: () => import("shiki/langs/lua.mjs"),
  makefile: () => import("shiki/langs/makefile.mjs"),
  markdown: () => import("shiki/langs/markdown.mjs"),
  php: () => import("shiki/langs/php.mjs"),
  python: () => import("shiki/langs/python.mjs"),
  ruby: () => import("shiki/langs/ruby.mjs"),
  rust: () => import("shiki/langs/rust.mjs"),
  scala: () => import("shiki/langs/scala.mjs"),
  shaderlab: () => import("shiki/langs/shaderlab.mjs"),
  shell: () => import("shiki/langs/shell.mjs"),
  sql: () => import("shiki/langs/sql.mjs"),
  svelte: () => import("shiki/langs/svelte.mjs"),
  swift: () => import("shiki/langs/swift.mjs"),
  toml: () => import("shiki/langs/toml.mjs"),
  tsx: () => import("shiki/langs/tsx.mjs"),
  typescript: () => import("shiki/langs/typescript.mjs"),
  vue: () => import("shiki/langs/vue.mjs"),
  xml: () => import("shiki/langs/xml.mjs"),
  yaml: () => import("shiki/langs/yaml.mjs"),
  zig: () => import("shiki/langs/zig.mjs"),
};

export function isSupportedHighlightLang(lang: string): boolean {
  return Object.prototype.hasOwnProperty.call(LANG_LOADERS, normalizeLang(lang));
}

let highlighterPromise: Promise<HighlighterCore> | null = null;
const langLoadPromises = new Map<string, Promise<void>>();

async function ensureLangLoaded(hl: HighlighterCore, rawLang: string): Promise<void> {
  const lang = normalizeLang(rawLang);
  const loader = LANG_LOADERS[lang];
  if (!loader) return;
  if (hl.getLoadedLanguages().includes(lang)) return;
  let inflight = langLoadPromises.get(lang);
  if (!inflight) {
    inflight = loader()
      .then((mod) => hl.loadLanguage(mod))
      .catch((err) => {
        langLoadPromises.delete(lang);
        throw err;
      });
    langLoadPromises.set(lang, inflight);
  }
  await inflight;
}

export async function getMarkdownHighlighter(langs?: string | readonly string[]): Promise<HighlighterCore> {
  if (!highlighterPromise) {
    highlighterPromise = createHighlighterCore({
      themes: [darkPlus, minLight],
      langs: [],
      engine: createJavaScriptRegexEngine(),
    });
  }
  const hl = await highlighterPromise;
  if (langs) {
    const list = typeof langs === "string" ? [langs] : langs;
    await Promise.all(list.map((l) => ensureLangLoaded(hl, l)));
  }
  return hl;
}
