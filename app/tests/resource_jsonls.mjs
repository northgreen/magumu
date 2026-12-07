// 2026：资源配置的实际CLI导出、JSONLS补全、中文悬浮与严格校验。
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve, join } from 'node:path';
import { createRequire } from 'node:module';
import { pathToFileURL } from 'node:url';
const dependencies = process.env.MAGUMU_JSONLS_ROOT
  || new URL('../../config/editor-tests/', import.meta.url).pathname;
const require = createRequire(join(resolve(dependencies), 'package.json'));
const { getLanguageService } = await import(pathToFileURL(join(dependencies,
  'node_modules/vscode-json-languageservice/lib/esm/jsonLanguageService.js')).href);
const { TextDocument } = require('vscode-languageserver-textdocument');
const binary = resolve(process.argv[2] || 'target/debug/magumu');
const directory = mkdtempSync(join(tmpdir(), 'magumu-resource-jsonls-'));
const environment = { ...process.env, HOME: join(directory, 'home'),
  XDG_CONFIG_HOME: join(directory, 'config'), XDG_STATE_HOME: join(directory, 'state'),
  XDG_CACHE_HOME: join(directory, 'cache') };
try {
  const path = join(directory, 'config.json');
  const value = { roles: [{ name: 'fixture', system_prompt: '资源测试规则', tools: [] }],
    providers: [], resources: { task_disk_bytes: 4096, task_cpu_seconds: 60,
      shared_roots: [directory] } };
  writeFileSync(path, JSON.stringify(value));
  const schema = JSON.parse(execFileSync(binary,
    ['config', 'schema', '--config', path], { env: environment }));
  const service = getLanguageService({ schemaRequestService: async () => {
    throw new Error('禁止网络Schema请求');
  } });
  service.configure({ validate: true, schemas: [{ uri: 'inmemory://resources',
    fileMatch: ['*'], schema }] });
  const document = value => TextDocument.create('file:///config.json', 'json', 1,
    JSON.stringify(value));
  const diagnostics = async value => {
    const doc = document(value);
    return service.doValidation(doc, service.parseJSONDocument(doc));
  };
  assert.deepEqual(await diagnostics(value), []);
  for (const [field, bad] of [['task_disk_bytes', 0], ['task_cpu_seconds', -1],
    ['task_cpu_cores', 1.5], ['host_memory_bytes', '4GiB'],
    ['scan_interval_ms', 99], ['shared_roots', ['relative']], ['typo', 1]]) {
    const invalid = structuredClone(value);
    invalid.resources[field] = bad;
    assert.ok((await diagnostics(invalid)).length > 0, field);
    writeFileSync(path, JSON.stringify(invalid));
    assert.throws(() => execFileSync(binary, ['config', 'check', '--config', path],
      { env: environment, stdio: 'pipe' }), field);
  }
  const doc = document(value);
  for (const field of ['task_disk_bytes', 'task_cpu_seconds', 'shared_roots']) {
    const hover = await service.doHover(doc,
      doc.positionAt(doc.getText().indexOf(`"${field}"`) + 2),
      service.parseJSONDocument(doc));
    assert.ok(hover, field);
    assert.match(JSON.stringify(hover.contents), /[\u4e00-\u9fff]/u, field);
  }
  const empty = TextDocument.create('file:///config.json', 'json', 1,
    '{"resources":{ }}');
  const completion = await service.doComplete(empty, empty.positionAt(14),
    service.parseJSONDocument(empty));
  for (const field of ['task_disk_bytes', 'task_cpu_seconds', 'shared_roots']) {
    assert.ok(completion.items.some(item => item.label === field), field);
  }
  writeFileSync(path, JSON.stringify(value));
  execFileSync(binary, ['config', 'check', '--config', path], { env: environment });
  console.log('资源JSONLS：补全、中文悬浮、严格单位与隔离CLI通过');
} finally {
  rmSync(directory, { recursive: true, force: true });
}
