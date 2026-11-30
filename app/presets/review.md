---
name: review
description: 按明确目标核对实现和证据
parameters:
  - name: target
    description: 本次审查范围
  - name: focus
    description: 优先检查的问题
    default: 正确性、权限和资源回收
---
请审查 {{target}}，重点检查 {{focus}}。
先定位相关实现与测试，再按证据列出具体问题和位置；推断应单独标注。
只进行读取与分析，修改操作另行确认。
