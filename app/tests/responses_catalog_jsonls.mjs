// 最终二进制离线目录的实际 JSONLS 补全、悬浮和严格诊断
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { pathToFileURL } from 'node:url';
import { resolve, join } from 'node:path';
const dependencies = resolve(process.env.JSONLS_NODE_MODULES
  || 'config/editor-tests/node_modules');
const require = createRequire(join(dependencies, '../package.json'));
const { TextDocument } = require('vscode-languageserver-textdocument');
const { getLanguageService } = await import(pathToFileURL(join(dependencies,
  'vscode-json-languageservice/lib/esm/jsonLanguageService.js')));
const binary = resolve(process.argv[2] || 'target/debug/next-agents');
const schema = execFileSync(binary, ['config', 'schema'], { encoding: 'utf8' });
const service = getLanguageService({
  schemaRequestService: async () => schema,
});
service.configure({ schemas: [{ uri: 'inmemory://schema', fileMatch: ['*'] }] });
function parse(text) {
  const document = TextDocument.create('file:///config.json', 'json', 1, text);
  return [document, service.parseJSONDocument(document)];
}
const provider = {
  name: 'fixture', adapter: 'openai-responses',
  endpoint: 'http://127.0.0.1:9/responses',
  models: [{ name: 'fixture', model: 'fixture', context_length: 8192,
    parameters: { reasoning: { effort: 'low' } } }],
};
const config = { roles: [{ name: 'fixture', system_prompt: 'fixture', tools: [] }],
  providers: [provider] };
// 根格式同时兼容本回归所属代码的当前声明，移除格式版本后自动失效。
if (JSON.parse(schema).properties.version) config.version = 2;
let text = JSON.stringify(config);
let [document, parsed] = parse(text);
assert.deepEqual(await service.doValidation(document, parsed), []);
const effort = text.indexOf('"effort"') + 2;
const hover = await service.doHover(document, document.positionAt(effort), parsed);
assert.ok(JSON.stringify(hover.contents).includes('推理强度'));
const adapter = text.indexOf('openai-responses') + 2;
const candidates = await service.doComplete(document,
  document.positionAt(adapter), parsed);
assert.ok(candidates.items.some(item => item.label.includes('openai-responses')));
provider.models[0].parameters = {};
text = JSON.stringify(config);
[document, parsed] = parse(text);
const parameters = text.indexOf('"parameters":{') + '"parameters":{'.length;
const options = await service.doComplete(document,
  document.positionAt(parameters), parsed);
assert.ok(options.items.some(item => item.label === 'reasoning'));
assert.ok(!options.items.some(item => item.label === 'frequency_penalty'));
provider.models[0].parameters.seed = 42;
[document, parsed] = parse(JSON.stringify(config));
assert.ok((await service.doValidation(document, parsed)).length > 0);
provider.adapter = 'third-party-adapter';
[document, parsed] = parse(JSON.stringify(config));
assert.deepEqual(await service.doValidation(document, parsed), []);
console.log('Responses JSONLS：候选、中文悬浮、专属补全、严格诊断、第三方引用通过');
