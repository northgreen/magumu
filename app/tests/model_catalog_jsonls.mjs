// 2026：实际CLI导出、JSONLS悬浮/补全/校验；全部输入为临时纯数据。
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve, join } from 'node:path';
import { createRequire } from 'node:module';
const require = createRequire(new URL(
  '../../config/editor-tests/package.json', import.meta.url,
));
const { getLanguageService } = await import(new URL(
  '../../config/editor-tests/node_modules/'
  + 'vscode-json-languageservice/lib/esm/jsonLanguageService.js',
  import.meta.url,
));
const { TextDocument } = require('vscode-languageserver-textdocument');
const binary = resolve(process.argv[2] || 'target/debug/next-agents');
const directory = mkdtempSync(join(tmpdir(), 'next-model-jsonls-'));
try {
  const input = join(directory, 'pi.json');
  const catalog = join(directory, 'catalog.json');
  const config = join(directory, 'config.json');
  writeFileSync(input, JSON.stringify([{ provider: 'origin', id: 'org/model',
    contextWindow: 32768, maxTokens: 2048, reasoning: true }]));
  execFileSync(binary, ['config', 'models', 'import-pi', '--source', input,
    '--out', catalog]);
  const value = {
    version: 2,
    roles: [{ name: 'fixture', system_prompt: 'fixture', tools: [] }],
    catalogs: [{ name: 'pi', path: catalog }],
    default_model: 'local/org/remote',
    providers: [{ name: 'local', adapter: 'openai-chat-completions',
      endpoint: 'http://127.0.0.1:1/chat/completions',
      models: [{ model: 'org/remote', metadata_from: 'origin/org/model' }] }],
  };
  writeFileSync(config, JSON.stringify(value));
  const schema = JSON.parse(execFileSync(binary,
    ['config', 'schema', '--config', config]));
  const service = getLanguageService({
    schemaRequestService: async () => { throw new Error('禁止网络'); },
  });
  service.configure({ validate: true, schemas: [{ uri: 'inmemory://catalog',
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
  const missingDefault = structuredClone(value);
  missingDefault.default_model = 'missing/default';
  assert.deepEqual(await diagnostics(missingDefault), [],
    '语法有效的缺失默认必须保留运行时回退');
  const missingMetadata = structuredClone(value);
  missingMetadata.providers[0].models[0].metadata_from = 'origin/missing';
  assert.ok((await diagnostics(missingMetadata)).length > 0,
    '所选目录的继承引用候选进入实际Schema');
  for (const [key, bad] of [['name', null], ['name', ''],
    ['context_length', null], ['max_output_tokens', 0]]) {
    const invalid = structuredClone(value);
    invalid.providers[0].models[0][key] = bad;
    assert.ok((await diagnostics(invalid)).length > 0, key);
  }
  const doc = document(value);
  for (const field of ['default_model', 'metadata_from']) {
    const hover = await service.doHover(doc,
      doc.positionAt(doc.getText().indexOf(`"${field}"`) + 2),
      service.parseJSONDocument(doc));
    assert.ok(hover, `${field}须有Schema说明`);
    assert.ok(JSON.stringify(hover.contents).includes('模型')
      || JSON.stringify(hover.contents).includes('目录'));
  }
  const empty = TextDocument.create('file:///config.json', 'json', 1, '{ }');
  const completions = await service.doComplete(empty, empty.positionAt(1),
    service.parseJSONDocument(empty));
  assert.ok(completions.items.some(item => item.label === 'default_model'));
  assert.ok(completions.items.some(item => item.label === 'catalogs'));
  const editing = structuredClone(value);
  editing.providers[0].models[0].metadata_from = '';
  const referenceDoc = document(editing);
  const referencePosition = referenceDoc.getText().indexOf('"metadata_from":""')
    + '"metadata_from":"'.length;
  const referenceCompletion = await service.doComplete(referenceDoc,
    referenceDoc.positionAt(referencePosition),
    service.parseJSONDocument(referenceDoc));
  assert.ok(referenceCompletion.items.some(item =>
    item.label.includes('origin/org/model')));
  execFileSync(binary, ['config', 'check', '--config', config]);
  console.log('模型目录JSONLS/CLI校验通过');
} finally {
  rmSync(directory, { recursive: true, force: true });
}
