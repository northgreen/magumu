// 2026：真实 CLI、JSONLS 与平台默认路径的离线联合验收
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { randomInt } from "node:crypto";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve, join } from "node:path";
import { pathToFileURL } from "node:url";
import { createRequire } from "node:module";

const modules = resolve(
	process.env.JSONLS_NODE_MODULES || "config/editor-tests/node_modules",
);
const require = createRequire(join(modules, "jsonc-package.json"));
const { TextDocument } = require("vscode-languageserver-textdocument");
const { getLanguageService } = await import(
	pathToFileURL(
		join(modules, "vscode-json-languageservice/lib/esm/jsonLanguageService.js"),
	)
);
const binary = resolve(process.argv[2] || "target/debug/magumu");
const editorOnly = process.env.JSONLS_ONLY === "1";
const root = mkdtempSync(join(tmpdir(), "magumu-jsonc-"));
const config = join(root, "config", "magumu");
mkdirSync(config, { recursive: true });
const env = {
	...process.env,
	HOME: root,
	XDG_CONFIG_HOME: join(root, "config"),
	XDG_STATE_HOME: join(root, "state"),
	XDG_CACHE_HOME: join(root, "cache"),
};
delete env.MAGUMU_CONFIG;
const run = (args) =>
	spawnSync(binary, args, {
		env,
		cwd: root,
		encoding: "utf8",
		timeout: 30000,
	});
const startup = ["--memory", "--no-log", "--config-sources"];
const required = '"roles":[{"name":"r","system_prompt":"r","tools":[]}],"providers":[]';
function check(args, success, pattern) {
    if (editorOnly) return;
	const result = run(args);
	assert.equal(
		result.status === 0,
		success,
		`${args.join(" ")}: ${result.stderr}`,
	);
	if (pattern) assert.match(result.stderr + result.stdout, pattern);
}
async function editor(schema, text, field, expectedValid) {
	const uri = "file:///config.jsonc";
	const service = getLanguageService({
		schemaRequestService: async () => {
			throw new Error("验收只允许已注册 Schema");
		},
	});
	service.configure({
		validate: true,
		allowComments: true,
		schemas: [{ uri: "inmemory://jsonc/schema", fileMatch: ["*"], schema }],
	});
	const document = TextDocument.create(uri, "jsonc", 1, text);
	const parsed = service.parseJSONDocument(document);
	const diagnostics = await service.doValidation(document, parsed, {
		comments: "ignore",
		trailingCommas: "ignore",
	});
	assert.equal(
		diagnostics.length === 0,
		expectedValid,
		JSON.stringify(diagnostics),
	);
	if (expectedValid) {
		const hover = await service.doHover(
			document,
			document.positionAt(text.indexOf(field) + 1),
			parsed,
		);
		assert.ok(hover && /\p{Script=Han}/u.test(JSON.stringify(hover.contents)));
	}
	return diagnostics;
}
try {
	const appSchema = JSON.parse(
		execFileSync(binary, ["config", "schema"], { env }),
	);
	const keysSchema = JSON.parse(
		execFileSync(binary, ["config", "schema", "--component", "keymap"], {
			env,
		}),
	);
	const app = join(config, "config.jsonc");
	const keys = join(config, "keys.jsonc");
	const unlimited = `{/*持续执行*/"max_steps":null,${required}}`;
	writeFileSync(app, unlimited);
	await editor(appSchema, unlimited, "max_steps", true);
	check(["config", "check", "--config", app], true);
	for (let sample = 0; sample < 8; sample++) {
		const value = randomInt(1, 1000);
		const text = `{/*中😀*/\r\n"max_steps":${value},//尾注释\r\n${required},}`;
		writeFileSync(app, text);
		await editor(appSchema, text, "max_steps", true);
		check(["config", "check", "--config", app], true);
		check(startup, true, /config\.jsonc/);
		const keyText = `{/*按键*/"stop_escalation_ms":${value},}`;
		writeFileSync(keys, keyText);
		await editor(keysSchema, keyText, "stop_escalation_ms", true);
		check(["config", "check", "--component", "keymap", "--config", keys], true);
		check(startup, true);
	}
	for (const [text, field] of [
		['{/*中*/\r\n"max_steps":-1,}', "max_steps"],
		['{"max_steps":1,"max_steps":2,}', "max_steps"],
		['{"unknown":1,}', "unknown"],
		['{"version":1,}', "version"],
	]) {
		const complete = text.slice(0, -1) + required + '}';
		writeFileSync(app, complete);
		await editor(appSchema, complete, field, false);
		check(["config", "check", "--config", app], false, /config\.jsonc/);
		check(startup, false, /config\.jsonc/);
	}
	writeFileSync(app, `{${required}}`);
	writeFileSync(keys, '{/*中😀*/\r\n"global":null,}');
	await editor(keysSchema, '{/*中😀*/\r\n"global":null,}', "global", false);
	check(
		["config", "check", "--component", "keymap", "--config", keys],
		false,
		/keys\.jsonc.*2:10.*\/global/,
	);
	check(startup, false, /keys\.jsonc.*2:10.*\/global/);
	writeFileSync(keys, "{}");
	writeFileSync(join(config, "keys.json"), "{}");
	check(startup, false, /ambiguous keys\.jsonc/);
	check([...startup, "--keys", keys], true);
	rmSync(join(config, "keys.json"));
	writeFileSync(join(config, "config.json"), "{}");
	check(startup, false, /ambiguous config\.jsonc/);
	check([...startup, "--config", app], true);
	rmSync(join(config, "config.json"));
	mkdirSync(join(root, ".magumu"));
	writeFileSync(join(root, ".magumu", "keys.jsonc"), "invalid");
	check(startup, true);
	check([...startup, "--keys", join(root, ".magumu", "keys.jsonc")], false);
	console.log(
        editorOnly
        ? "通过：JSONLS JSONC中文悬浮/严格诊断；CLI与启动验收本次跳过"
        : "通过：JSONC中文悬浮/严格诊断、CLI、默认目录、歧义、显式优先、项目隔离",
	);
} finally {
	rmSync(root, { recursive: true, force: true });
}
