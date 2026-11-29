// 2026：宿主实际 Schema 的推理等级、转移格式、悬浮和补全回归。
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve, join } from 'node:path';
import { createRequire } from 'node:module';
import { pathToFileURL } from 'node:url';
const modules = process.env.MAGUMU_JSONLS_MODULES
  || new URL('../../config/editor-tests/', import.meta.url).pathname;
const require = createRequire(join(modules, 'package.json'));
const { getLanguageService } = await import(pathToFileURL(join(modules,
  'node_modules/vscode-json-languageservice/lib/esm/jsonLanguageService.js')));
const { TextDocument } = require('vscode-languageserver-textdocument');
const binary = resolve(process.argv[2] || 'target/debug/magumu');
const directory = mkdtempSync(join(tmpdir(), 'magumu-model-controls-jsonls-'));
try {
  const config = join(directory, 'config.json');
  const value = {
    thinking: 'low',
    subagents: { max_tasks: 8, max_concurrent: 2, max_depth: 2 },
    roles: [{ name: 'fixture', system_prompt: 'fixture', tools: [] }],
    providers: ['primary', 'backup'].map(name => ({
      name, adapter: 'openai-chat-completions',
      endpoint: 'http://127.0.0.1:1/generate',
      retry: { failover: name === 'primary' ? ['backup/main'] : [] },
      models: [{ name: 'main', model: 'remote', context_length: 32768,
        thinking_levels: ['low', 'high'] }],
    })),
  };
  writeFileSync(config, JSON.stringify(value));
  const schema = JSON.parse(execFileSync(binary,
    ['config', 'schema', '--config', config]));
  const service = getLanguageService({
    schemaRequestService: async () => { throw new Error('禁止网络'); },
  });
  service.configure({ validate: true, schemas: [{ uri: 'inmemory://controls',
    fileMatch: ['*'], schema }] });
  function document(value) {
    return TextDocument.create('file:///config.json', 'json', 1,
      JSON.stringify(value));
  }
  async function diagnostics(value) {
    const doc = document(value);
    return service.doValidation(doc, service.parseJSONDocument(doc));
  }
  assert.deepEqual(await diagnostics(value), []);
  for (const field of ['max_tasks', 'max_concurrent', 'max_depth']) {
    const invalid = structuredClone(value);
    invalid.subagents[field] = 0;
    assert.ok((await diagnostics(invalid)).length > 0, field);
  }
  for (const bad of ['none', 'ultra', 1]) {
    const invalid = structuredClone(value);
    invalid.thinking = bad;
    assert.ok((await diagnostics(invalid)).length > 0);
  }
  for (const bad of ['', ' backup', 'backup/', 'backup/main\n']) {
    const invalid = structuredClone(value);
    invalid.providers[0].retry.failover = [bad];
    assert.ok((await diagnostics(invalid)).length > 0, bad);
  }
  const duplicate = structuredClone(value);
  duplicate.providers[0].retry.failover = ['backup', 'backup'];
  assert.ok((await diagnostics(duplicate)).length > 0);
  const doc = document(value);
  for (const field of ['thinking', 'thinking_levels', 'failover', 'subagents']) {
    const hover = await service.doHover(doc,
      doc.positionAt(doc.getText().indexOf(`"${field}"`) + 2),
      service.parseJSONDocument(doc));
    assert.ok(hover, field);
  }
  const editing = structuredClone(value);
  editing.thinking = '';
  const input = document(editing);
  const at = input.getText().indexOf('"thinking":""') + '"thinking":"'.length;
  const completion = await service.doComplete(input, input.positionAt(at),
    service.parseJSONDocument(input));
  for (const level of ['off', 'minimal', 'low', 'medium', 'high']) {
    assert.ok(completion.items.some(item => item.label.includes(level)), level);
  }
  execFileSync(binary, ['config', 'check', '--config', config]);
  console.log('JSONLS thinking/failover/subagents 格式、等级、悬浮、补全及实际配置校验通过');
} finally {
  rmSync(directory, { recursive: true, force: true });
}
