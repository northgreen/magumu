// 对真实应用导出包与仓库样例做互操作检查，不复制Schema或字段说明。
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { getLanguageService } from 'vscode-json-languageservice';
import { TextDocument } from 'vscode-languageserver-textdocument';
import { pathToFileURL } from 'node:url';
import { resolve } from 'node:path';

const [schemaPath, configurationPath] = process.argv.slice(2);
if (!schemaPath || !configurationPath) {
  throw new Error('用法：node application.mjs SCHEMA CONFIG');
}
const schema = JSON.parse(await readFile(schemaPath, 'utf8'));
const text = await readFile(configurationPath, 'utf8');
const uri = pathToFileURL(resolve(configurationPath)).href;
const value = JSON.parse(text);
const declaredSchema = new URL(value.$schema, uri).href;
const service = getLanguageService({
  workspaceContext: {
    resolveRelativePath: (relative, resource) => new URL(relative, resource).href,
  },
  schemaRequestService: async (requested) => {
    if (requested === declaredSchema) return JSON.stringify(schema);
    throw new Error('应用Schema必须是本地自包含包');
  },
});
service.configure({
  validate: true,
  schemas: [{ uri: 'inmemory://application/schema', fileMatch: ['*'], schema }],
});
async function diagnostics(value) {
  const document = TextDocument.create(uri, 'json', 1, JSON.stringify(value));
  return service.doValidation(document, service.parseJSONDocument(document));
}
assert.deepEqual(await diagnostics(value), [], '仓库实际样例必须通过编辑器校验');
for (const invalid of [
  { ...value, version: 1 },
  { ...value, max_steps: 0 },
  { ...value, maxAgents: 4 },
]) {
  assert.ok((await diagnostics(invalid)).length > 0);
}
const empty = TextDocument.create(uri, 'json', 2, '{ }');
const completion = await service.doComplete(
  empty, empty.positionAt(1), service.parseJSONDocument(empty),
);
for (const field of ['roles', 'providers', 'max_steps']) {
  assert.ok(completion.items.some((item) => item.label === field), field);
}
const document = TextDocument.create(uri, 'json', 3, text);
const rolePosition = text.indexOf('"roles"');
assert.ok(rolePosition >= 0, '样例应含角色设置');
const hover = await service.doHover(
  document, document.positionAt(rolePosition + 2),
  service.parseJSONDocument(document),
);
assert.ok(hover, '实际字段应有悬浮说明');
assert.ok(
  JSON.stringify(hover.contents).includes(schema.properties.roles.description),
  '悬浮必须来自实际Schema说明',
);
const configured = structuredClone(value);
configured.providers = [{
  name: 'local', adapter: 'openai-chat-completions',
  endpoint: 'http://127.0.0.1:1/v1/chat/completions',
  models: [{ name: 'one', model: 'test', context_length: 32768, max_output_tokens: 4096 }],
}];
configured.providers[0].options = { prompt_cache: { retention: 'invalid' } };
assert.ok((await diagnostics(configured)).length > 0, 'Adapter约束不能在导出时丢失');
configured.providers[0].options.prompt_cache.retention = 'short';
const cacheText = JSON.stringify(configured);
const cacheDocument = TextDocument.create(uri, 'json', 4, cacheText);
const cacheHover = await service.doHover(
  cacheDocument, cacheDocument.positionAt(cacheText.indexOf('"retention"') + 2),
  service.parseJSONDocument(cacheDocument),
);
assert.ok(cacheHover && JSON.stringify(cacheHover.contents).includes('缓存'),
  'Adapter的缓存字段也必须提供中文说明');
configured.providers[0].options.prompt_cache = {};
const editText = JSON.stringify(configured);
const editDocument = TextDocument.create(uri, 'json', 5, editText);
const marker = '"prompt_cache":{';
const cacheCompletion = await service.doComplete(
  editDocument, editDocument.positionAt(editText.indexOf(marker) + marker.length),
  service.parseJSONDocument(editDocument),
);
assert.ok(cacheCompletion.items.some((item) => item.label === 'retention'),
  'JSONLS应按当前Adapter提供专属选项补全');
console.log('应用JSONLS通过：真实样例、严格约束、中文悬浮及Adapter专属字段补全');
