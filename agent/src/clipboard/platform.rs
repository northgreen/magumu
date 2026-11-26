//! 系统图片剪贴板桥；固定脚本不读取用户代码，stdout只承载PNG字节

/// Windows STA线程读取系统Image并编码PNG；未在Windows实机验证
pub(super) const WINDOWS: &str = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$image = [System.Windows.Forms.Clipboard]::GetImage()
if ($null -eq $image) { exit 2 }
try {
    $stream = New-Object System.IO.MemoryStream
    try {
        $image.Save($stream, [System.Drawing.Imaging.ImageFormat]::Png)
        if ($stream.Length -gt 8388608) { exit 3 }
        $bytes = $stream.ToArray()
        [Console]::OpenStandardOutput().Write($bytes, 0, $bytes.Length)
    } finally { $stream.Dispose() }
} finally { $image.Dispose() }
"#;

/// macOS通过AppKit读取NSImage；依赖系统Swift工具，未在macOS实机验证
pub(super) const MACOS: &str = r#"
import AppKit
import Foundation
import Darwin
let pasteboard = NSPasteboard.general
guard let image = NSImage(pasteboard: pasteboard),
      let tiff = image.tiffRepresentation,
      let bitmap = NSBitmapImageRep(data: tiff),
      let png = bitmap.representation(using: .png, properties: [:]),
      png.count <= 8_388_608 else { exit(2) }
FileHandle.standardOutput.write(png)
"#;
