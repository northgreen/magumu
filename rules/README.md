# AST结构检查

使用ast-grep检查Rust组件装配与回调的结构问题。配置入口为仓库根目录`sgconfig.yml`，目录路径相对此配置，不依赖开发者机器路径

本地已验证ast-grep 0.42.2

## 组件内联控制流

规则：`rust-component-inline-control-flow`

检查直接传给下列API的闭包：

- `provide`、`provide_with`、`provide_in`、`provide_bundle_in`
- `Object::export`、`export_owner`
- `endpoint`

按AST识别其中两类结构：

1. 内含至少5个分支的`match`
2. 连同当前闭包至少3层闭包嵌套，并包含if/match/loop/while/for或select宏

换行、缩进、全限定路径或显式泛型不能绕过检查；兄弟闭包不算嵌套。具名分派函数和只克隆状态、转交具名函数的薄工厂不会命中。纯转交闭包没有控制流时不由此规则报告

规则默认warning，提示拆分具名方法与清理流程，不提供自动修复。它是可读性启发式，不检查业务正确性，也不是Rust类型分析：同名API、必要的局部回调可能仍需人工判断。它不扫描任意长函数、不限制字符行宽、不展开其他宏内部的Rust代码。包含同一问题的外层工厂和内层回调可能分别报告，诊断数不等于独立问题数

## 使用

在仓库根目录执行：

```sh
ast-grep test
ast-grep scan --filter '^rust-component-inline-control-flow$' --report-style short
```

需要作为失败门禁时显式升级为error：

```sh
ast-grep scan --filter '^rust-component-inline-control-flow$' --error=rust-component-inline-control-flow --report-style short
```

仅测试新增案例的命中、不校验诊断快照：

```sh
ast-grep test --skip-snapshot-tests
```

规则变更后确认诊断位置合理，再更新并提交快照：

```sh
ast-grep test --update-all
ast-grep test
```

正反例在`rule-tests/rust-component-inline-control-flow-test.yml`，快照在其`__snapshots__/`子目录。不自动改Rust实现，也不设置忽略名单掩盖现有诊断
