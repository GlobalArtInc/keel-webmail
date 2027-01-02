import {
  cpSync,
  existsSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { brotliCompressSync, constants } from 'node:zlib';

const BUILT = fileURLToPath(new URL('../dist/webmail/', import.meta.url));
const FONTS = fileURLToPath(new URL('../node_modules/@fontsource/ibm-plex-sans/', import.meta.url));
const PAGE = fileURLToPath(new URL('../../crates/webmail/page/', import.meta.url));
const KEPT = '.gitignore';
const PACKED = /\.(js|css|json|svg)$/;

if (!existsSync(join(BUILT, 'index.html'))) {
  throw new Error(`${BUILT} has no index.html: run pnpm build first`);
}
for (const name of readdirSync(PAGE).filter((each) => each !== KEPT)) {
  rmSync(join(PAGE, name), { recursive: true });
}
cpSync(BUILT, PAGE, { recursive: true });
cpSync(join(FONTS, 'LICENSE'), join(PAGE, 'media', 'ibm-plex-sans-licence.txt'));

const files = readdirSync(PAGE, { recursive: true })
  .filter((name) => name !== KEPT && statSync(join(PAGE, name)).isFile())
  .sort();
let plain = 0;
let packed = 0;
for (const name of files) {
  const bytes = readFileSync(join(PAGE, name));
  plain += bytes.length;
  if (PACKED.test(name)) {
    const params = {
      [constants.BROTLI_PARAM_QUALITY]: 11,
      [constants.BROTLI_PARAM_SIZE_HINT]: bytes.length,
    };
    const small = brotliCompressSync(bytes, { params });
    packed += small.length;
    writeFileSync(join(PAGE, `${name}.br`), small);
  }
  console.log(`${String(bytes.length).padStart(9)} ${name}`);
}
console.log(
  `${PAGE}: ${files.length} files of ${plain} bytes, and ${packed} bytes packed beside them`,
);
