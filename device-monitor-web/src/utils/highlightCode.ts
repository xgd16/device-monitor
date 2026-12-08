import hljs from 'highlight.js/lib/core';
import bash from 'highlight.js/lib/languages/bash';
import c from 'highlight.js/lib/languages/c';
import cpp from 'highlight.js/lib/languages/cpp';
import csharp from 'highlight.js/lib/languages/csharp';
import css from 'highlight.js/lib/languages/css';
import dockerfile from 'highlight.js/lib/languages/dockerfile';
import diff from 'highlight.js/lib/languages/diff';
import go from 'highlight.js/lib/languages/go';
import html from 'highlight.js/lib/languages/xml';
import ini from 'highlight.js/lib/languages/ini';
import java from 'highlight.js/lib/languages/java';
import javascript from 'highlight.js/lib/languages/javascript';
import json from 'highlight.js/lib/languages/json';
import kotlin from 'highlight.js/lib/languages/kotlin';
import lua from 'highlight.js/lib/languages/lua';
import makefile from 'highlight.js/lib/languages/makefile';
import markdown from 'highlight.js/lib/languages/markdown';
import php from 'highlight.js/lib/languages/php';
import python from 'highlight.js/lib/languages/python';
import ruby from 'highlight.js/lib/languages/ruby';
import rust from 'highlight.js/lib/languages/rust';
import sql from 'highlight.js/lib/languages/sql';
import swift from 'highlight.js/lib/languages/swift';
import typescript from 'highlight.js/lib/languages/typescript';
import yaml from 'highlight.js/lib/languages/yaml';

hljs.registerLanguage('bash', bash);
hljs.registerLanguage('sh', bash);
hljs.registerLanguage('shell', bash);
hljs.registerLanguage('c', c);
hljs.registerLanguage('cpp', cpp);
hljs.registerLanguage('csharp', csharp);
hljs.registerLanguage('css', css);
hljs.registerLanguage('dockerfile', dockerfile);
hljs.registerLanguage('diff', diff);
hljs.registerLanguage('go', go);
hljs.registerLanguage('html', html);
hljs.registerLanguage('xml', html);
hljs.registerLanguage('ini', ini);
hljs.registerLanguage('toml', ini);
hljs.registerLanguage('java', java);
hljs.registerLanguage('javascript', javascript);
hljs.registerLanguage('js', javascript);
hljs.registerLanguage('json', json);
hljs.registerLanguage('kotlin', kotlin);
hljs.registerLanguage('lua', lua);
hljs.registerLanguage('makefile', makefile);
hljs.registerLanguage('markdown', markdown);
hljs.registerLanguage('md', markdown);
hljs.registerLanguage('php', php);
hljs.registerLanguage('python', python);
hljs.registerLanguage('py', python);
hljs.registerLanguage('ruby', ruby);
hljs.registerLanguage('rust', rust);
hljs.registerLanguage('rs', rust);
hljs.registerLanguage('sql', sql);
hljs.registerLanguage('swift', swift);
hljs.registerLanguage('typescript', typescript);
hljs.registerLanguage('ts', typescript);
hljs.registerLanguage('yaml', yaml);
hljs.registerLanguage('yml', yaml);

const LANG_ALIASES: Record<string, string> = {
  shell: 'bash',
  sh: 'bash',
  js: 'javascript',
  ts: 'typescript',
  py: 'python',
  rs: 'rust',
  md: 'markdown',
  yml: 'yaml',
  html: 'xml',
};

export function normalizeHighlightLang(lang: string): string {
  const key = lang.toLowerCase();
  return LANG_ALIASES[key] ?? key;
}

export function highlightCode(text: string, lang?: string): { html: string; language: string } {
  const normalized = lang ? normalizeHighlightLang(lang) : '';
  try {
    if (normalized && hljs.getLanguage(normalized)) {
      return {
        html: hljs.highlight(text, { language: normalized }).value,
        language: normalized,
      };
    }
  } catch {
    // fall through
  }

  const auto = hljs.highlightAuto(text);
  return {
    html: auto.value,
    language: auto.language ?? 'text',
  };
}

export function guessLangFromFilename(name: string): string | undefined {
  const lower = name.toLowerCase();
  // 无扩展名的约定文件名，必须在 dot 判断之前返回
  if (lower === 'dockerfile' || lower === 'makefile') return lower;
  if (lower === 'cmakelists.txt') return 'cmake';
  const dot = name.lastIndexOf('.');
  if (dot <= 0) return undefined;
  const ext = name.slice(dot + 1).toLowerCase();
  const map: Record<string, string> = {
    sh: 'bash',
    bash: 'bash',
    zsh: 'bash',
    rs: 'rust',
    py: 'python',
    js: 'javascript',
    jsx: 'javascript',
    mjs: 'javascript',
    ts: 'typescript',
    tsx: 'typescript',
    json: 'json',
    jsonc: 'json',
    yaml: 'yaml',
    yml: 'yaml',
    css: 'css',
    scss: 'css',
    less: 'css',
    html: 'html',
    htm: 'html',
    xml: 'xml',
    svg: 'xml',
    md: 'markdown',
    markdown: 'markdown',
    toml: 'toml',
    ini: 'ini',
    conf: 'ini',
    env: 'ini',
    go: 'go',
    c: 'c',
    h: 'c',
    cpp: 'cpp',
    cc: 'cpp',
    cxx: 'cpp',
    hpp: 'cpp',
    cs: 'csharp',
    java: 'java',
    kt: 'kotlin',
    kts: 'kotlin',
    swift: 'swift',
    php: 'php',
    rb: 'ruby',
    lua: 'lua',
    sql: 'sql',
    dockerfile: 'dockerfile',
    // systemd unit / 常见配置文件按 ini 处理，CodeMirror 侧会显示 systemd 标签
    service: 'ini',
    socket: 'ini',
    timer: 'ini',
    target: 'ini',
    mount: 'ini',
    automount: 'ini',
    path: 'ini',
    slice: 'ini',
    scope: 'ini',
    device: 'ini',
    swap: 'ini',
    cfg: 'ini',
    in: 'ini',
    properties: 'ini',
    desktop: 'ini',
    mk: 'makefile',
    mak: 'makefile',
    diff: 'diff',
    patch: 'diff',
  };
  return map[ext];
}
