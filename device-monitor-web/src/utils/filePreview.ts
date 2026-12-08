export type PreviewKind =
  | 'image'
  | 'video'
  | 'audio'
  | 'pdf'
  | 'markdown'
  | 'csv'
  | 'json'
  | 'html'
  | 'text'
  | 'archive'
  | 'binary';

const IMAGE_EXTS = new Set(['jpg', 'jpeg', 'png', 'gif', 'webp', 'svg', 'bmp', 'ico', 'avif']);
const VIDEO_EXTS = new Set(['mp4', 'webm', 'mov', 'm4v', 'mkv', 'avi']);
const AUDIO_EXTS = new Set(['mp3', 'wav', 'ogg', 'oga', 'flac', 'm4a', 'aac', 'opus']);
const MARKDOWN_EXTS = new Set(['md', 'markdown', 'mdx']);
const CSV_EXTS = new Set(['csv', 'tsv']);
const JSON_EXTS = new Set(['json', 'jsonc']);
const HTML_EXTS = new Set(['html', 'htm']);
const ARCHIVE_EXTS = new Set(['zip', '7z', 'rar', 'tar', 'gz', 'tgz', 'bz2', 'xz']);

/** 明确按二进制处理、不显示预览入口的扩展名 */
const BINARY_EXTS = new Set([
  'exe',
  'dll',
  'dylib',
  'so',
  'a',
  'o',
  'obj',
  'bin',
  'dat',
  'apk',
  'deb',
  'rpm',
  'img',
  'iso',
  'dtb',
  'dtbo',
  'ko',
  'db',
  'sqlite',
  'sqlite3',
  'pyc',
  'class',
  'jar',
  'wasm',
  'ttf',
  'otf',
  'woff',
  'woff2',
  'eot',
  'mp4',
  'mkv',
  'avi',
  'mov',
  'm4v',
  'webm',
]);

export function fileExtension(name: string): string {
  const dot = name.lastIndexOf('.');
  if (dot <= 0) return '';
  return name.slice(dot + 1).toLowerCase();
}

export function getPreviewKind(name: string, isBinary = false): PreviewKind {
  const ext = fileExtension(name);
  if (IMAGE_EXTS.has(ext)) return 'image';
  if (VIDEO_EXTS.has(ext)) return 'video';
  if (AUDIO_EXTS.has(ext)) return 'audio';
  if (ext === 'pdf') return 'pdf';
  if (MARKDOWN_EXTS.has(ext)) return 'markdown';
  if (CSV_EXTS.has(ext)) return 'csv';
  if (JSON_EXTS.has(ext)) return 'json';
  if (HTML_EXTS.has(ext)) return 'html';
  if (ARCHIVE_EXTS.has(ext)) return 'archive';
  if (isBinary || BINARY_EXTS.has(ext)) return 'binary';
  // 无扩展名/未知扩展名：先尝试按文本打开，后端读到 NUL/非法 UTF-8 会返回 is_binary
  return 'text';
}

/** 列表里是否显示「预览」入口（图片/视频等即使解码失败也值得打开看看） */
export function isPreviewable(name: string): boolean {
  const kind = getPreviewKind(name);
  return kind !== 'binary';
}

export function isImageFile(name: string): boolean {
  return IMAGE_EXTS.has(fileExtension(name));
}

/** 能否用后端缩略图接口（SVG/AVIF/HEIC 等不能） */
export function isThumbableImage(name: string): boolean {
  return ['jpg', 'jpeg', 'png', 'gif', 'webp', 'bmp', 'tif', 'tiff'].includes(fileExtension(name));
}

export function isArchiveFile(name: string): boolean {
  return ARCHIVE_EXTS.has(fileExtension(name));
}

export function isVideoFile(name: string): boolean {
  return VIDEO_EXTS.has(fileExtension(name));
}

export function isAudioFile(name: string): boolean {
  return AUDIO_EXTS.has(fileExtension(name));
}
