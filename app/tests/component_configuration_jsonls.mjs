// 实际 CLI 导出 → JSONLS；不执行候选代码或模型，所有文件位于临时目录
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve, join } from 'node:path';
import { createRequire } from 'node:module';
const require = createRequire(new URL(
  '../../config/editor-tests/package.json', import.meta.url,
));
const languageServicePath = '../../config/editor-tests/node_modules/'
  + 'vscode-json-languageservice/lib/esm/jsonLanguageService.js';
const { getLanguageService } = await import(
  new URL(languageServicePath, import.meta.url),
);
const { TextDocument } = require('vscode-languageserver-textdocument');
const binary = resolve(process.argv[2] || 'target/debug/next-agents');
const directory = mkdtempSync(join(tmpdir(), 'next-component-jsonls-'));
const uri = 'file:///configuration.json';
const schemaUri = 'inmemory://selected/schema';
let selectedSchema;
const service = getLanguageService({
  schemaRequestService: async (requested) => {
    if (requested === schemaUri) return JSON.stringify(selectedSchema);
    throw new Error('所有引用必须在导出包内，不允许下载');
  },
});
const document = {
  version: 2,
  roles: [{ name: 'fixture', system_prompt: 'fixture', tools: [] }],
  providers: [],
  components: [],
};
function publish(name, type, description) {
  const code = join(directory, `${name}.lua`);
  const source = "error('CLI must not execute this initializer')";
  writeFileSync(code, source);
  writeFileSync(`${code}.config.json`, JSON.stringify({
    version: 1, backend: 'lua', interface: `example.${name}/v1`,
    source_sha256: createHash('sha256').update(source).digest('hex'),
    schema: {
      description: '组件自己的配置', type: 'object',
      additionalProperties: false, required: ['setting'],
      properties: { setting: { $ref: '#/definitions/Shared' } },
      definitions: { Shared: { description, type } },
    },
  }));
  return {
    name, backend: 'lua', backend_version: 2, path: code,
    target: { kind: 'service', interface: `example.${name}/v1` },
    settings: { setting: type === 'string' ? 'fixture' : 17 },
  };
}
function exportSchema() {
  const path = join(directory, 'config.json');
  writeFileSync(path, JSON.stringify(document));
  return JSON.parse(execFileSync(binary, [
    'config', 'schema', '--config', path,
  ], { env: { ...process.env, HOME: directory,
    XDG_STATE_HOME: join(directory, 'state'),
    XDG_CONFIG_HOME: join(directory, 'global') } }));
}
function configure(schema) {
  selectedSchema = schema;
  service.configure({ validate: true,
    schemas: [{ uri: schemaUri, fileMatch: ['*'] }] });
  service.resetSchema(schemaUri);
}
async function diagnostics(value) {
  const text = TextDocument.create(uri, 'json', 1, JSON.stringify(value));
  return service.doValidation(text, service.parseJSONDocument(text));
}
async function hover() {
  const text = TextDocument.create(uri, 'json', 1, JSON.stringify(document));
  const position = text.getText().indexOf('"setting"');
  return service.doHover(text, text.positionAt(position + 2),
    service.parseJSONDocument(text));
}
try {
  document.components.push(publish('alpha', 'string', '甲组件独立说明'));
  configure(exportSchema());
  assert.deepEqual(await diagnostics(document), []);
  assert.ok(JSON.stringify((await hover()).contents).includes('甲组件独立说明'));

  // 同名 Shared 定义必须保持隔离，重新导出后集合立即可用
  document.components.push(publish('beta', 'integer', '乙组件整数说明'));
  configure(exportSchema());
  assert.deepEqual(await diagnostics(document), []);
  const invalid = structuredClone(document);
  invalid.components[0].settings.setting = 17;
  assert.ok((await diagnostics(invalid)).length > 0);
  invalid.components[0].settings.setting = 'valid';
  invalid.components[1].settings.unregistered = true;
  assert.ok((await diagnostics(invalid)).length > 0);

  publish('alpha', 'string', '甲组件更新后的说明');
  configure(exportSchema());
  assert.ok(JSON.stringify((await hover()).contents)
    .includes('甲组件更新后的说明'));
  console.log('动态组件 JSONLS 通过：代码不执行、本地引用、同名定义隔离、重导出刷新');
} finally {
  rmSync(directory, { recursive: true, force: true });
}
