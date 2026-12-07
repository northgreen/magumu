#!/usr/bin/env python3
"""null默认模型最大输出能力，长度终止保留原因与正文并可继续对话"""

from pty_model_error import main

if __name__ == "__main__":
    main(truncated=True)
