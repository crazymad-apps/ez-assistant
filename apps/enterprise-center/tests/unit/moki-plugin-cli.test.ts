import { execFile } from 'node:child_process';
import { createWriteStream } from 'node:fs';
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { copyFile, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { pipeline } from 'node:stream/promises';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { gzipSync } from 'node:zlib';
import { afterEach, describe, expect, it } from 'vitest';
import { ZipFile } from 'yazl';

async function writeZip(targetPath: string, entries: { name: string; content: string | Buffer }[]): Promise<Buffer> {
  const zip = new ZipFile();
  for (const entry of entries) {
    zip.addBuffer(typeof entry.content === 'string' ? Buffer.from(entry.content, 'utf8') : entry.content, entry.name, {
      compress: true,
    });
  }
  zip.end();
  await pipeline(zip.outputStream, createWriteStream(targetPath));
  return readFile(targetPath);
}

/** 构造最小 POSIX ustar tar.gz 用于测试独立 CLI 的 tar.gz/tgz 校验能力。 */
async function writeTarGz(targetPath: string, entries: { name: string; content: string | Buffer }[]): Promise<Buffer> {
  const blocks: Buffer[] = [];
  for (const entry of entries) {
    const data = typeof entry.content === 'string' ? Buffer.from(entry.content, 'utf8') : entry.content;
    const header = Buffer.alloc(512);
    header.write(entry.name, 0, 'utf8');
    header.write('0000644\0', 100, 'ascii');
    header.write('0000000\0', 108, 'ascii');
    header.write('0000000\0', 116, 'ascii');
    header.write(`${data.length.toString(8).padStart(11, '0')}\0`, 124, 'ascii');
    header.write(`${Math.floor(Date.now() / 1000).toString(8).padStart(11, '0')}\0`, 136, 'ascii');
    header.fill(0x20, 148, 156);
    header[156] = 0x30; // regular file
    header.write('ustar\0', 257, 'ascii');
    header.write('00', 263, 'ascii');
    let sum = 0;
    for (let i = 0; i < 512; i += 1) sum += header[i]!;
    header.write(`${sum.toString(8).padStart(6, '0')}\0 `, 148, 'ascii');
    blocks.push(header);
    if (data.length > 0) {
      const padded = Buffer.alloc(Math.ceil(data.length / 512) * 512);
      data.copy(padded);
      blocks.push(padded);
    }
  }
  blocks.push(Buffer.alloc(1024));
  const gz = gzipSync(Buffer.concat(blocks));
  await writeFile(targetPath, gz);
  return gz;
}

const execFileAsync = promisify(execFile);
const __dirname = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(__dirname, '../../../..');
const sourceCliPath = resolve(repoRoot, 'scripts/moki-plugin.mjs');

const VALID_SVG = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" rx="12" fill="#2563eb"/></svg>';
const UNSAFE_SVG = '<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>';

const tempDirs: string[] = [];

async function makeTempDir() {
  const base = resolve(repoRoot, '.runtime-test');
  await mkdir(base, { recursive: true });
  const dir = await mkdtemp(resolve(base, 'moki-cli-'));
  tempDirs.push(dir);
  return dir;
}

afterEach(async () => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()!;
    await rm(dir, { recursive: true, force: true });
  }
});

/** 将 scripts/moki-plugin.mjs 复制到完全脱离仓库目录结构的独立临时目录中运行，验证零外部依赖。 */
async function runStandaloneCli(dir: string, args: string[], env: Record<string, string> = {}) {
  const copiedCli = resolve(dir, 'moki-plugin.mjs');
  await copyFile(sourceCliPath, copiedCli);
  try {
    const { stdout, stderr } = await execFileAsync(process.execPath, [copiedCli, ...args], {
      env: { ...process.env, ...env },
      cwd: dir,
    });
    return { code: 0, stdout, stderr };
  } catch (error: unknown) {
    const err = error as { code?: number; stdout?: string; stderr?: string };
    return { code: err.code ?? 1, stdout: err.stdout ?? '', stderr: err.stderr ?? '' };
  }
}

describe('scripts/moki-plugin.mjs standalone CLI', () => {
  it('prints usage help when copied standalone to an external directory', async () => {
    const dir = await makeTempDir();
    const result = await runStandaloneCli(dir, ['--help']);
    expect(result.code).toBe(0);
    expect(result.stdout).toContain('Moki Plugin CLI');
    expect(result.stdout).toContain('moki-plugin publish');
  });

  it('validates compressed ZIP and TAR.GZ v3 archives standalone without enterprise-center dist', async () => {
    const dir = await makeTempDir();
    const manifest = JSON.stringify({
      format_version: 3,
      name: 'demo-cli',
      version: '1.0.0',
      display_name: 'CLI 演示插件',
      description: '用于验证独立 moki-plugin CLI 的最小插件包',
      platforms: [{ os: 'macos', arch: 'arm64' }],
      min_host_version: '0.38.0',
      icon: 'resources/icon.svg',
      category: 'development',
      tags: ['cli', 'demo'],
      skills: ['hello'],
      mcp: ['demo-mcp'],
      configuration: [],
      external_software: [],
    });
    const entries = [
      { name: 'plugin.json', content: manifest },
      { name: 'resources/icon.svg', content: VALID_SVG },
      { name: 'skills/hello/SKILL.md', content: '---\nname: hello\ndescription: >\n  多行技能描述内容\n---\nHello' },
      {
        name: 'mcp/demo-mcp/server.json',
        content: JSON.stringify({ mcpServers: { 'demo-mcp': { url: 'https://example.com/mcp' } } }),
      },
    ];

    const zipPath = resolve(dir, 'demo-cli-1.0.0.zip');
    await writeZip(zipPath, entries);
    const zipRes = await runStandaloneCli(dir, ['validate', zipPath, '--json']);
    expect(zipRes.code).toBe(0);
    const zipParsed = JSON.parse(zipRes.stdout);
    expect(zipParsed.ok).toBe(true);
    expect(zipParsed.manifest.name).toBe('demo-cli');
    expect(zipParsed.manifest.category).toBe('development');
    expect(zipParsed.icon.mime).toBe('image/svg+xml');

    const tgzPath = resolve(dir, 'demo-cli-1.0.0.tgz');
    await writeTarGz(tgzPath, entries);
    const tgzRes = await runStandaloneCli(dir, ['validate', tgzPath, '--json']);
    expect(tgzRes.code).toBe(0);
    const tgzParsed = JSON.parse(tgzRes.stdout);
    expect(tgzParsed.ok).toBe(true);
    expect(tgzParsed.format).toBe('tar_gzip');
    expect(tgzParsed.icon.mime).toBe('image/svg+xml');
  });

  it('rejects missing icons and unsafe SVG scripts with structured diagnostics', async () => {
    const dir = await makeTempDir();
    const missingZip = resolve(dir, 'missing-icon.zip');
    await writeZip(missingZip, [
      {
        name: 'plugin.json',
        content: JSON.stringify({
          format_version: 3,
          name: 'broken-cli',
          version: '1.0.0',
          display_name: '坏包',
          description: '测试缺失图标诊断',
          platforms: [{ os: 'macos', arch: 'arm64' }],
          min_host_version: '0.38.0',
          icon: 'resources/missing.svg',
          skills: ['hello'],
          mcp: [],
          configuration: [],
          external_software: [],
        }),
      },
      { name: 'skills/hello/SKILL.md', content: '---\nname: hello\ndescription: say hello\n---\nHello' },
    ]);

    const missingRes = await runStandaloneCli(dir, ['validate', missingZip, '--json']);
    expect(missingRes.code).toBe(1);
    expect(JSON.parse(missingRes.stdout).diagnostics.some((item: { code: string }) => item.code === 'ICON_FILE_MISSING')).toBe(true);

    const unsafeZip = resolve(dir, 'unsafe-svg.zip');
    await writeZip(unsafeZip, [
      {
        name: 'plugin.json',
        content: JSON.stringify({
          format_version: 3,
          name: 'unsafe-svg',
          version: '1.0.0',
          display_name: '恶意图标',
          description: '测试 SVG 脚本拦截',
          platforms: [{ os: 'macos', arch: 'arm64' }],
          min_host_version: '0.38.0',
          icon: 'resources/icon.svg',
          skills: ['hello'],
          mcp: [],
          configuration: [],
          external_software: [],
        }),
      },
      { name: 'resources/icon.svg', content: UNSAFE_SVG },
      { name: 'skills/hello/SKILL.md', content: '---\nname: hello\ndescription: say hello\n---\nHello' },
    ]);
    const unsafeRes = await runStandaloneCli(dir, ['validate', unsafeZip, '--json']);
    expect(unsafeRes.code).toBe(1);
    expect(JSON.parse(unsafeRes.stdout).diagnostics.some((item: { code: string }) => item.code === 'ICON_SVG_UNSAFE')).toBe(true);

    const badSkillMcpZip = resolve(dir, 'bad-skill-mcp.zip');
    await writeZip(badSkillMcpZip, [
      {
        name: 'plugin.json',
        content: JSON.stringify({
          format_version: 3,
          name: 'bad-skill-mcp',
          version: '1.0.0',
          display_name: '坏技能与MCP',
          description: '验证 frontmatter 与 MCP JSON 预检',
          platforms: [{ os: 'macos', arch: 'arm64' }],
          min_host_version: '0.38.0',
          skills: ['hello'],
          mcp: ['svc'],
          configuration: [],
          external_software: [],
        }),
      },
      { name: 'skills/hello/SKILL.md', content: '---\nname: wrong-name\n---\nBody' },
      { name: 'mcp/svc/server.json', content: '{not-valid-json' },
    ]);
    const badSkillMcpRes = await runStandaloneCli(dir, ['validate', badSkillMcpZip, '--json']);
    expect(badSkillMcpRes.code).toBe(1);
    const badCodes = JSON.parse(badSkillMcpRes.stdout).diagnostics.map((item: { code: string }) => item.code);
    expect(badCodes).toContain('SKILL_FILE_INVALID');
    expect(badCodes).toContain('MCP_CONFIG_INVALID');
  });

  it('publishes archive with Bearer token and handles center diagnostics cleanly', async () => {
    const dir = await makeTempDir();
    const archivePath = resolve(dir, 'demo-pub-1.0.0.zip');
    const zipBytes = await writeZip(archivePath, [
      {
        name: 'plugin.json',
        content: JSON.stringify({
          format_version: 3,
          name: 'demo-pub',
          version: '1.0.0',
          display_name: '发布演示',
          description: '演示自动发布',
          platforms: [{ os: 'macos', arch: 'arm64' }],
          min_host_version: '0.38.0',
          skills: ['hello'],
          mcp: [],
          configuration: [],
          external_software: [],
        }),
      },
      { name: 'skills/hello/SKILL.md', content: '---\nname: hello\ndescription: say hello\n---\nHello' },
    ]);

    let receivedUrl = '';
    let receivedAuth = '';
    let receivedType = '';
    let receivedLen = 0;
    let mode: 'ok' | 'fail' = 'ok';

    const server = createServer((req, res) => {
      receivedUrl = req.url ?? '';
      receivedAuth = String(req.headers.authorization ?? '');
      receivedType = String(req.headers['content-type'] ?? '');
      const chunks: Buffer[] = [];
      req.on('data', chunk => chunks.push(chunk));
      req.on('end', () => {
        receivedLen = Buffer.concat(chunks).length;
        if (req.method === 'GET') {
          res.writeHead(200, { 'Content-Type': 'application/json' });
          res.end(JSON.stringify({
            package: { name: 'demo-pub', version: '1.0.0', status: 'published', sha256: 'a'.repeat(64), size_bytes: receivedLen || 128 },
          }));
          return;
        }
        if (mode === 'ok') {
          res.writeHead(201, { 'Content-Type': 'application/json' });
          res.end(JSON.stringify({
            result: 'created',
            package: { name: 'demo-pub', version: '1.0.0', status: 'published', sha256: 'a'.repeat(64), size_bytes: receivedLen },
          }));
        } else {
          res.writeHead(400, { 'Content-Type': 'application/json' });
          res.end(JSON.stringify({
            error: {
              code: 'INVALID_PACKAGE',
              message: '校验未通过',
              diagnostics: [{ code: 'MANIFEST_CATEGORY_INVALID', path: 'plugin.json#category', message: '分类不在白名单内' }],
            },
          }));
        }
      });
    });

    await new Promise<void>(resolveListen => server.listen(0, '127.0.0.1', resolveListen));
    const port = (server.address() as AddressInfo).port;
    const center = `http://127.0.0.1:${port}`;
    try {
      const okRes = await runStandaloneCli(
        dir,
        ['publish', archivePath, '--center', center, '--scope', 'system', '--publish', '--json'],
        { MOKI_PLUGIN_TOKEN: 'mpt_test_secret_token' },
      );
      expect(okRes.code).toBe(0);
      expect(receivedUrl).toBe('/api/system/plugin-packages?publish=true');
      expect(receivedAuth).toBe('Bearer mpt_test_secret_token');
      expect(receivedType).toBe('application/zip');
      expect(receivedLen).toBe(zipBytes.length);
      expect(JSON.parse(okRes.stdout).data.package.status).toBe('published');

      mode = 'fail';
      const failRes = await runStandaloneCli(
        dir,
        ['publish', archivePath, '--center', center, '--scope', 'organization', '--skip-validate'],
        { MOKI_PLUGIN_TOKEN: 'mpt_test_secret_token' },
      );
      expect(failRes.code).toBe(1);
      expect(failRes.stderr).toContain('MANIFEST_CATEGORY_INVALID');
      expect(failRes.stderr).toContain('plugin.json#category');

      const statusRes = await runStandaloneCli(
        dir,
        ['status', '--center', center, '--scope', 'system', '--name', 'demo-pub', '--version', '1.0.0'],
        { MOKI_PLUGIN_TOKEN: 'mpt_test_secret_token' },
      );
      expect(statusRes.code).toBe(0);
      expect(statusRes.stdout).toContain('demo-pub@1.0.0');
      expect(statusRes.stdout).toContain('status=published');
    } finally {
      await new Promise<void>(resolveClose => server.close(() => resolveClose()));
    }
  });
});
