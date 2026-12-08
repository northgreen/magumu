import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { getLanguageService } from 'vscode-json-languageservice';
import { TextDocument } from 'vscode-languageserver-textdocument';

const schemaUri = 'https://editor-tests.invalid/waiting.schema.json';
const documentUri = 'file:///editor-tests/waiting.json';
const field = 'read_idle_ms';

/** 在入口读取导出产物；不维护第二份 Schema 或字段说明。 */
async function loadSchema() {
  const args = process.argv.slice(2);
  if (args.length !== 1) {
    throw new Error('用法：node verify.mjs <导出的 Schema 文件路径>');
  }
  const schema = JSON.parse(await readFile(args[0], 'utf8'));
  const description = schema.properties?.[field]?.description;
  assert.equal(typeof description, 'string', '字段必须有 description');
  assert.match(description, /\p{Script=Han}/u, '字段说明必须包含中文');
  return { schema, description };
}

/** 所有请求只访问登记的内存映射，绝不回退到 HTTP 或文件读取。 */
function createEditor(schema) {
  const schemas = new Map([[schemaUri, JSON.stringify(schema)]]);
  const requests = [];
  async function schemaRequestService(uri) {
    requests.push(uri);
    if (!schemas.has(uri)) {
      throw new Error(`未登记的 Schema URI：${uri}`);
    }
    return schemas.get(uri);
  }
  const service = getLanguageService({ schemaRequestService });
  service.configure({
    validate: true,
    schemas: [{ uri: schemaUri, fileMatch: [documentUri] }],
  });
  return { service, schemas, requests };
}

/** 每个用例真实解析 JSON 文档，不绕过语言服务的语法树。 */
function parseDocument(service, text, uri = documentUri) {
  const document = TextDocument.create(uri, 'json', 1, text);
  const parsed = service.parseJSONDocument(document);
  return { document, parsed };
}

/** LSP 的文档可能是字符串、MarkupContent 或 MarkedString 数组。 */
function documentationText(value) {
  if (typeof value === 'string') return value;
  if (Array.isArray(value)) return value.map(documentationText).join('\n');
  return value?.value ?? '';
}

async function verifyCompletion(service, description) {
  const { document, parsed } = parseDocument(service, '{}');
  const completion = await service.doComplete(
    document,
    document.positionAt(1),
    parsed,
  );
  const item = completion?.items.find((entry) => entry.label === field);
  assert.ok(item, '空对象补全应包含 read_idle_ms');
  assert.ok(
    documentationText(item.documentation).includes(description),
    '补全必须直接呈现 Schema 中完整的中文说明',
  );
}

async function readHover(service, document, parsed) {
  const offset = document.getText().indexOf(field) + 2;
  const hover = await service.doHover(
    document,
    document.positionAt(offset),
    parsed,
  );
  assert.ok(hover, '已有字段必须提供悬浮说明');
  return documentationText(hover.contents);
}

async function verifyHover(service, description) {
  const { document, parsed } = parseDocument(
    service,
    '{"read_idle_ms": 1000}',
  );
  const text = await readHover(service, document, parsed);
  assert.ok(text.includes(description), '悬浮必须保留完整中文 description');
  return { document, parsed };
}

async function verifyValidation(service) {
  const valid = ['{}', '{"read_idle_ms": 1}', '{"read_idle_ms": null}'];
  for (const text of valid) {
    const { document, parsed } = parseDocument(service, text);
    const diagnostics = await service.doValidation(document, parsed);
    assert.deepEqual(diagnostics, [], `有效配置不应有诊断：${text}`);
  }
  const invalid = [
    ['{"read_idle_ms": 0}', /minimum|greater|less/i, '0'],
    ['{"read_idle_ms": "bad"}', /type|integer/i, '"bad"'],
    ['{"read_idle_ms": 1.5}', /type|integer/i, '1.5'],
    ['{"unknown": 1}', /not allowed|additional/i, '"unknown"'],
  ];
  for (const [text, message, token] of invalid) {
    const { document, parsed } = parseDocument(service, text);
    const diagnostics = await service.doValidation(document, parsed);
    const diagnostic = diagnostics.find((item) => message.test(item.message));
    assert.ok(diagnostic, `应有对应约束诊断：${text}`);
    assert.ok([1, 2].includes(diagnostic.severity), '诊断不得被关闭');
    assert.ok(
      document.getText(diagnostic.range).includes(token),
      `诊断应定位到无效值或未知字段：${text}`,
    );
  }
}

/** 保持 URI 与已解析文档不变，只替换内存产物并清除 Schema 缓存。 */
async function verifyRefresh(editor, schema, description, document, parsed) {
  const updated = structuredClone(schema);
  const newDescription = `${description} 编辑器刷新后的说明。`;
  updated.properties[field].description = newDescription;
  editor.schemas.set(schemaUri, JSON.stringify(updated));
  const before = editor.requests.length;
  assert.equal(editor.service.resetSchema(schemaUri), true);
  const hover = await readHover(editor.service, document, parsed);
  assert.ok(hover.includes(newDescription), '清缓存后悬浮必须更新');
  assert.ok(editor.requests.length > before, '刷新必须重新请求同一 URI');
  await verifyCompletion(editor.service, newDescription);
}

/** 用真实解析及校验触发拒绝路径，不能悄悄忽略未登记引用。 */
async function verifyUnknownUri(service, requests) {
  const unknownUri = 'https://editor-tests.invalid/unregistered.schema.json';
  const { document, parsed } = parseDocument(
    service,
    JSON.stringify({ $schema: unknownUri }),
    'file:///editor-tests/unregistered.json',
  );
  const diagnostics = await service.doValidation(document, parsed);
  assert.ok(requests.includes(unknownUri), '必须经过内存请求服务');
  assert.ok(
    diagnostics.some((item) => item.message.includes('未登记的 Schema URI')),
    '未登记 URI 必须产生加载失败诊断',
  );
}

async function main() {
  const { schema, description } = await loadSchema();
  const editor = createEditor(schema);
  await verifyCompletion(editor.service, description);
  const { document, parsed } = await verifyHover(editor.service, description);
  await verifyValidation(editor.service);
  await verifyRefresh(editor, schema, description, document, parsed);
  assert.ok(editor.requests.length >= 2, '必须真实加载并刷新外部 Schema');
  assert.ok(editor.requests.every((uri) => uri === schemaUri));
  await verifyUnknownUri(editor.service, editor.requests);
  console.log('通过：补全、中文悬浮、有效值、无效值诊断、缓存刷新、离线拒绝');
}

main().catch((error) => {
  console.error(`JSONLS 验收失败：${error.message}`);
  process.exitCode = 1;
});
