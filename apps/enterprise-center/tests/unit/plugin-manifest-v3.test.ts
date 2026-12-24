import { createWriteStream } from 'node:fs';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { pipeline } from 'node:stream/promises';
import { afterAll, expect, it } from 'vitest';
import { ZipFile } from 'yazl';
import { parseManifest } from '../../dist/plugins/manifest.js';
import { scanArchive } from '../../dist/plugins/archive.js';
import { validateIcon } from '../../dist/plugins/icons.js';

type ManifestCase = {
  name: string;
  accept: boolean;
  patches: { path: string; value?: unknown; remove?: boolean }[];
};

type IconCase = {
  name: string;
  path: string;
  encoding: 'base64' | 'utf8';
  content: string;
  accept: boolean;
};

const fixture = JSON.parse(
  await readFile(resolve('../../packages/assistant-protocol/fixtures/plugin-manifest-v3.json'), 'utf8'),
) as {
  base: Record<string, unknown>;
  manifest_cases: ManifestCase[];
  icon_cases: IconCase[];
};

const root = await mkdtemp(resolve('../../.runtime-test/v038-f01-m0-'));
afterAll(() => rm(root, { recursive: true }));

function applyPatches(base: Record<string, unknown>, patches: ManifestCase['patches']): Record<string, unknown> {
  const copy = structuredClone(base);
  for (const patch of patches) {
    const parts = patch.path.slice(1).split('/');
    let parent = copy;
    for (const part of parts.slice(0, -1)) parent = parent[part] as Record<string, unknown>;
    const key = parts.at(-1)!;
    if (patch.remove) delete parent[key];
    else parent[key] = patch.value;
  }
  return copy;
}

for (const item of fixture.manifest_cases) {
  it(`manifest v3: ${item.name}`, () => {
    const manifest = applyPatches(fixture.base, item.patches);
    const parse = () => parseManifest(Buffer.from(JSON.stringify(manifest)));
    if (item.accept) expect(parse).not.toThrow();
    else expect(parse).toThrow();
  });
}

for (const item of fixture.icon_cases) {
  it(`icon safety: ${item.name}`, () => {
    const bytes = item.encoding === 'base64' ? Buffer.from(item.content, 'base64') : Buffer.from(item.content, 'utf8');
    const result = validateIcon(item.path, bytes);
    expect(result.ok).toBe(item.accept);
  });
}

it('icon safety: 超过 256 KiB 的合法头图标被拒绝', () => {
  const pngHeader = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  const oversized = Buffer.concat([pngHeader, Buffer.alloc(256 * 1024)]);
  const result = validateIcon('resources/big.png', oversized);
  expect(result.ok).toBe(false);
  if (!result.ok) expect(result.code).toBe('ICON_TOO_LARGE');
});

async function buildZip(entries: Record<string, Buffer | string>, filename: string) {
  const archive = new ZipFile();
  for (const [name, content] of Object.entries(entries)) {
    archive.addBuffer(Buffer.from(content), name, { compress: false });
  }
  archive.end();
  await pipeline(archive.outputStream, createWriteStream(filename));
}

it('v3 归档扫描同时验证声明图标存在、安全以及超候选缓存上限时兜底重读', async () => {
  const baseManifest = applyPatches(fixture.base, [{ path: '/category', value: 'data' }]);
  const validSvg = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="10"/></svg>';
  const skill = '---\nname: brand-scan\ndescription: Scan brand signals\n---\nBody';

  // 正常 v3 包通过
  const okPath = join(root, 'v3-ok.zip');
  await buildZip({
    'plugin.json': JSON.stringify(baseManifest),
    'skills/brand-scan/SKILL.md': skill,
    'resources/icon.svg': validSvg,
  }, okPath);
  const parsed = await scanArchive(okPath, 'zip', new AbortController().signal);
  expect(parsed.format_version).toBe(3);
  expect(parsed.category).toBe('data');
  expect(parsed.icon).toBe('resources/icon.svg');

  // 缺失声明图标拒绝
  const missingIcon = join(root, 'v3-missing-icon.zip');
  await buildZip({
    'plugin.json': JSON.stringify(baseManifest),
    'skills/brand-scan/SKILL.md': skill,
  }, missingIcon);
  await expect(scanArchive(missingIcon, 'zip', new AbortController().signal)).rejects.toMatchObject({ code: 'PACKAGE_INVALID' });

  // 含 script 的 SVG 图标拒绝
  const unsafeIcon = join(root, 'v3-unsafe-icon.zip');
  await buildZip({
    'plugin.json': JSON.stringify(baseManifest),
    'skills/brand-scan/SKILL.md': skill,
    'resources/icon.svg': '<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>',
  }, unsafeIcon);
  await expect(scanArchive(unsafeIcon, 'zip', new AbortController().signal)).rejects.toMatchObject({ code: 'PACKAGE_INVALID' });

  // 包内有超过 16 个无关图片时，目标图标位于末尾仍可兜底定向重读并校验通过
  const manyImages: Record<string, Buffer | string> = {
    'plugin.json': JSON.stringify({ ...baseManifest, icon: 'resources/zz-target.svg' }),
    'skills/brand-scan/SKILL.md': skill,
  };
  for (let i = 0; i < 20; i++) {
    manyImages[`resources/extra-${String(i).padStart(2, '0')}.svg`] = validSvg;
  }
  manyImages['resources/zz-target.svg'] = validSvg;
  const fallbackPath = join(root, 'v3-many-icons.zip');
  await buildZip(manyImages, fallbackPath);
  const fallbackParsed = await scanArchive(fallbackPath, 'zip', new AbortController().signal);
  expect(fallbackParsed.icon).toBe('resources/zz-target.svg');
});
