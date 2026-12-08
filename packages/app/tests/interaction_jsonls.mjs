// 2026: runtime CLI schemas and JSONLS share strict editor/hint constraints.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve, join } from 'node:path';
import { createRequire } from 'node:module';
import { pathToFileURL } from 'node:url';
const dependencyRoot = resolve(process.env.MAGUMU_JSONLS_ROOT || 'config/editor-tests');
const require = createRequire(join(dependencyRoot,'package.json'));
const {getLanguageService} = await import(pathToFileURL(join(dependencyRoot,'node_modules/vscode-json-languageservice/lib/esm/jsonLanguageService.js')));
const {TextDocument} = require('vscode-languageserver-textdocument');
const binary = resolve(process.argv[2]);
const root = mkdtempSync(join(tmpdir(),'magumu-interaction-jsonls-'));
const env = {...process.env,HOME:join(root,'home'),XDG_CONFIG_HOME:join(root,'global'),XDG_STATE_HOME:join(root,'state'),XDG_CACHE_HOME:join(root,'cache')};
try {
  const base = {roles:[{name:'reviewer',system_prompt:'规则',tools:[]}],providers:[]};
  const path = join(root,'config.json'); writeFileSync(path,JSON.stringify(base));
  for (const component of ['external_editor','keymap']) {
    const schema = execFileSync(binary,['config','schema','--config',path,'--component',component],{env}).toString();
    const service = getLanguageService({schemaRequestService:async()=>schema});
    service.configure({schemas:[{uri:`inmemory://${component}`,fileMatch:['*']}]});
    async function diagnostics(value) {
      const document = TextDocument.create(`file:///${component}.json`,'json',1,JSON.stringify(value));
      return service.doValidation(document,service.parseJSONDocument(document));
    }
    const valid = component === 'keymap'
      ? [{which_key:{}},{which_key:{enabled:false,delay_ms:0,width:16,height:5}}, {which_key:{delay_ms:60000,width:240,height:80}}]
      : [{argv:[]},{argv:['/tmp/editor path','--wait','']},{argv:['vim']}];
    const invalid = component === 'keymap'
      ? [{which_key:{width:15}},{which_key:{height:4}},{which_key:{delay_ms:60001}},{which_key:{delay_ms:1.1}},{which_key:{delay_ms:-1}},{which_key:{enabled:'yes'}},{which_key:{extra:true}}]
      : [{argv:['']},{argv:['   ']},{argv:['bad\u0000']},{argv:['x','bad\u0000']},{argv:'vim'},{argv:Array(65).fill('vim')},{shell:'sh'}];
    for (const value of valid) assert.deepEqual(await diagnostics(value),[],JSON.stringify(value));
    for (const value of invalid) assert.ok((await diagnostics(value)).length,JSON.stringify(value));
    const value = valid[1];
    const document = TextDocument.create(`file:///${component}.json`,'json',1,JSON.stringify(value));
    const field = component === 'keymap'?'delay_ms':'argv';
    const hover = await service.doHover(document,document.positionAt(document.getText().indexOf(field)+2),service.parseJSONDocument(document));
    assert.ok(JSON.stringify(hover).match(/毫秒|argv|参数/));
  }
  for (const argv of [[],['/tmp/editor path','--wait'],[''],['a\u0000']]) {
    const value = {...base,external_editor:{argv}}; writeFileSync(path,JSON.stringify(value));
    let accepted = true;
    try { execFileSync(binary,['config','check','--config',path],{env,stdio:'pipe'}); }
    catch { accepted=false; }
    assert.equal(accepted,argv.length===0 || argv[0]==='/tmp/editor path');
  }
  console.log('PASS interaction JSONLS: hints/editor schema, strict fields/ranges/argv, Chinese hover and actual CLI validation');
} finally { rmSync(root,{recursive:true,force:true}); }
