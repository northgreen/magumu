#!/usr/bin/env python3
"""不设置max_tokens，收到服务端长度终止后明确失败，保留部分正文并可继续对话"""

from pty_model_error import main

if __name__ == "__main__":
    main(truncated=True)
