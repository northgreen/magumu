// 2026：真实CLI发布默认角色Schema，经JSONLS校验、悬浮及补全。
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve, join } from 'node:path';
import { createRequire } from 'node:module';
import { pathToFileURL } from 'node:url';
const dependencyRoot = resolve(process.env.MAGUMU_JSONLS_ROOT
  || 'config/editor-tests');
const require = createRequire(join(dependencyRoot, 'package.json'));
const { getLanguageService } = await import(pathToFileURL(join(dependencyRoot,
  'node_modules/vscode-json-languageservice/lib/esm/jsonLanguageService.js')));
const { TextDocument } = require('vscode-languageserver-textdocument');
const binary = resolve(process.argv[2] || 'target/debug/magumu');
const root = mkdtempSync(join(tmpdir(), 'magumu-default-jsonls-'));
try {
  const value = {
    roles: [{ name: 'custom', system_prompt: '自定义规则', tools: [] }],
    providers: [], default_role: 'custom',
  };
  const config = join(root, 'config.json');
  writeFileSync(config, JSON.stringify(value));
  const schema = execFileSync(binary,
    ['config', 'schema', '--config', config], { env: {
      PATH: process.env.PATH, HOME: join(root, 'home'),
      XDG_CONFIG_HOME: join(root, 'global'),
      XDG_STATE_HOME: join(root, 'state'),
      XDG_CACHE_HOME: join(root, 'cache'),
    } }).toString();
  const service = getLanguageService({ schemaRequestService: async () => schema });
  service.configure({ schemas: [{ uri: 'inmemory://role', fileMatch: ['*'] }] });
  async function diagnostics(document) {
    const text = TextDocument.create('file:///role.json', 'json', 1,
      JSON.stringify(document));
    return service.doValidation(text, service.parseJSONDocument(text));
  }
  assert.deepEqual(await diagnostics(value), []);
  assert.deepEqual(await diagnostics({ ...value, default_role: null }), []);
  assert.ok((await diagnostics({ ...value, default_role: 'missing' })).length);
  assert.ok((await diagnostics({ ...value, default_role: 7 })).length);
  const text = TextDocument.create('file:///role.json', 'json', 1,
    JSON.stringify(value));
  const hover = await service.doHover(text,
    text.positionAt(text.getText().indexOf('default_role') + 2),
    service.parseJSONDocument(text));
  assert.ok(JSON.stringify(hover).includes('首次创建'));
  const completions = await service.doComplete(text,
    text.positionAt(text.getText().lastIndexOf('custom') + 2),
    service.parseJSONDocument(text));
  assert.ok(completions.items.some(item => item.label.includes('custom')));
  console.log('默认角色 JSONLS 通过：CLI、本地Schema、名称补全、中文说明、非法引用');
} finally {
  rmSync(root, { recursive: true, force: true });
}
