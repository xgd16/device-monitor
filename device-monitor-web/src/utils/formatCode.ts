import type { Plugin } from 'prettier';

type PluginKey =
  'babel' | 'estree' | 'typescript' | 'html' | 'postcss' | 'markdown' | 'yaml' | 'graphql';

interface FormatterTarget {
  parser: string;
  plugins: PluginKey[];
}

/** Prettier 只负责“显示层格式化”；调用方不得把结果写回文件 */
const FORMATTERS: Record<string, FormatterTarget> = {
  js: { parser: 'babel', plugins: ['babel', 'estree'] },
  jsx: { parser: 'babel', plugins: ['babel', 'estree'] },
  mjs: { parser: 'babel', plugins: ['babel', 'estree'] },
  cjs: { parser: 'babel', plugins: ['babel', 'estree'] },
  ts: { parser: 'typescript', plugins: ['typescript', 'estree'] },
  tsx: { parser: 'typescript', plugins: ['typescript', 'estree'] },
  mts: { parser: 'typescript', plugins: ['typescript', 'estree'] },
  cts: { parser: 'typescript', plugins: ['typescript', 'estree'] },
  json: { parser: 'json', plugins: ['babel', 'estree'] },
  jsonc: { parser: 'json5', plugins: ['babel', 'estree'] },
  css: { parser: 'css', plugins: ['postcss'] },
  scss: { parser: 'scss', plugins: ['postcss'] },
  less: { parser: 'less', plugins: ['postcss'] },
  html: { parser: 'html', plugins: ['html'] },
  htm: { parser: 'html', plugins: ['html'] },
  vue: { parser: 'vue', plugins: ['html'] },
  md: { parser: 'markdown', plugins: ['markdown'] },
  markdown: { parser: 'markdown', plugins: ['markdown'] },
  yaml: { parser: 'yaml', plugins: ['yaml'] },
  yml: { parser: 'yaml', plugins: ['yaml'] },
  graphql: { parser: 'graphql', plugins: ['graphql'] },
  gql: { parser: 'graphql', plugins: ['graphql'] },
};

const PLUGIN_LOADERS: Record<PluginKey, () => Promise<unknown>> = {
  babel: () => import('prettier/plugins/babel'),
  estree: () => import('prettier/plugins/estree'),
  typescript: () => import('prettier/plugins/typescript'),
  html: () => import('prettier/plugins/html'),
  postcss: () => import('prettier/plugins/postcss'),
  markdown: () => import('prettier/plugins/markdown'),
  yaml: () => import('prettier/plugins/yaml'),
  graphql: () => import('prettier/plugins/graphql'),
};

function fileExtension(name: string): string {
  const dot = name.lastIndexOf('.');
  if (dot <= 0) return '';
  return name.slice(dot + 1).toLowerCase();
}

export function canFormatCode(filename: string): boolean {
  return Boolean(FORMATTERS[fileExtension(filename)]);
}

export async function formatCode(source: string, filename: string): Promise<string> {
  const target = FORMATTERS[fileExtension(filename)];
  if (!target) {
    throw new Error('该文件类型暂不支持格式化');
  }

  // Prettier 本体和插件都动态加载，避免把 1MB+ 的格式化器打进首屏
  const [prettier, ...plugins] = await Promise.all([
    import('prettier/standalone'),
    ...target.plugins.map((key) => PLUGIN_LOADERS[key]()),
  ]);

  return prettier.format(source, {
    parser: target.parser,
    plugins: plugins as unknown as Plugin[],
    printWidth: 100,
    tabWidth: 2,
    useTabs: false,
    singleQuote: true,
    semi: true,
    trailingComma: 'all',
  });
}
