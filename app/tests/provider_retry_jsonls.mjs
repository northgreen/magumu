// 2026：公开配置 Schema、JSONLS 和真实 config check 的重试规则一致性
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { createRequire } from 'node:module';
import { resolve, join } from 'node:path';
import { pathToFileURL } from 'node:url';
const dependencies = resolve(process.env.JSONLS_NODE_MODULES
  || 'config/editor-tests/node_modules');
const require = createRequire(join(dependencies, '../package.json'));
const { TextDocument } = require('vscode-languageserver-textdocument');
const { getLanguageService } = await import(pathToFileURL(join(dependencies,
  'vscode-json-languageservice/lib/esm/jsonLanguageService.js')));
const binary = resolve(process.argv[2] || 'target/debug/magumu');
const directory = mkdtempSync(join(tmpdir(), 'magumu-retry-jsonls-'));
try {
  const file = join(directory, 'config.json');
  const value = {
    roles: [{ name: 'fixture', system_prompt: 'fixture', tools: [] }],
    providers: [{ name: 'fixture', adapter: 'openai-chat-completions',
      endpoint: 'http://127.0.0.1:9/chat',
      retry: { rules: [{ id: 'busy', http_status: [409], code: ['busy'],
        message_regex: '(?i)try later', max_attempts: 3 }] },
      models: [{ name: 'fixture', model: 'fixture', context_length: 8192 }] }],
  };
  writeFileSync(file, JSON.stringify(value));
  const schema = JSON.parse(execFileSync(binary, [
    'config', 'schema', '--config', file,
  ], {
    encoding: 'utf8',
  }));
  const service = getLanguageService({
    schemaRequestService: async () => { throw new Error('禁止网络'); },
  });
  service.configure({ validate: true, schemas: [{ uri: 'inmemory://retry',
    fileMatch: ['*'], schema }] });
  function parse(value) {
    const document = TextDocument.create('file:///config.json', 'json', 1,
      JSON.stringify(value));
    return [document, service.parseJSONDocument(document)];
  }
  const [document, parsed] = parse(value);
  assert.deepEqual(await service.doValidation(document, parsed), []);
  execFileSync(binary, ['config', 'check', '--config', file]);
  const defs = schema.definitions.agent.definitions;
  assert.equal(defs.RetryPolicy.properties.max_attempts.default, 1);
  assert.equal(defs.RetryRule.properties.max_attempts.default, undefined);
  assert.deepEqual(defs.RetryPolicy.properties.rules.default, []);
  assert.ok(defs.RetryRule.examples.length > 0);
  const target = schema.definitions.application.definitions.ComponentTarget;
  const adapterTarget = target.oneOf.find(item =>
    item.properties?.kind?.const === 'adapter');
  assert.equal(adapterTarget.properties.version.default, 8,
    '导出Adapter默认major须与当前typed契约一致');
  for (const name of ['http_status', 'code', 'message_regex', 'max_attempts']) {
    const position = document.getText().indexOf(`"${name}"`) + 2;
    const hover = await service.doHover(document,
      document.positionAt(position), parsed);
    assert.ok(hover, `${name}中文悬浮`);
    assert.ok(/[\u4e00-\u9fff]/u.test(JSON.stringify(hover.contents)));
  }
  const editing = structuredClone(value);
  editing.providers[0].retry.rules = [{}];
  const [editDocument, editParsed] = parse(editing);
  const at = editDocument.getText().indexOf('"rules":[{')
    + '"rules":[{'.length;
  const completion = await service.doComplete(editDocument,
    editDocument.positionAt(at), editParsed);
  for (const name of ['http_status', 'code', 'message_regex', 'max_attempts']) {
    assert.ok(completion.items.some(item => item.label === name), name);
  }
  const invalid = [
    { id: 'empty' },
    { id: 'auth', http_status: [401] },
    { id: 'auth', http_status: [403] },
    { id: 'range', http_status: [600] },
    { id: 'bad', code: ['has spaces'] },
    { id: 'attempts', code: ['busy'], max_attempts: 0 },
    { id: 'attempts', code: ['busy'], max_attempts: -1 },
    { id: 'attempts', code: ['busy'], max_attempts: 1.5 },
    { id: 'unknown', code: ['busy'], unknown: true },
  ];
  for (const rule of invalid) {
    const bad = structuredClone(value);
    bad.providers[0].retry.rules = [rule];
    const [doc, tree] = parse(bad);
    assert.ok((await service.doValidation(doc, tree)).length > 0,
      JSON.stringify(rule));
    writeFileSync(file, JSON.stringify(bad));
    assert.notEqual(spawnSync(binary,
      ['config', 'check', '--config', file]).status, 0);
  }
  for (const attempts of [null, 1, 11, Number.MAX_SAFE_INTEGER]) {
    for (const rule of [false, true]) {
      const valid = structuredClone(value);
      const retry = valid.providers[0].retry;
      if (rule) retry.rules[0].max_attempts = attempts;
      else retry.max_attempts = attempts;
      const [doc, tree] = parse(valid);
      assert.deepEqual(await service.doValidation(doc, tree), []);
      writeFileSync(file, JSON.stringify(valid));
      execFileSync(binary, ['config', 'check', '--config', file]);
    }
  }
  const badRegex = structuredClone(value);
  badRegex.providers[0].retry.rules[0].message_regex = '[';
  writeFileSync(file, JSON.stringify(badRegex));
  const result = spawnSync(binary, ['config', 'check', '--config', file], {
    encoding: 'utf8',
  });
  assert.notEqual(result.status, 0);
  // 应用来源边缘保留固定 Configuration 分类，省略可能含秘密的配置值。
  assert.match(result.stderr, /Configuration|InvalidConfig/);
  console.log('Provider规则JSONLS/Schema默认值/补全/悬浮/config check通过');
} finally {
  rmSync(directory, { recursive: true, force: true });
}
