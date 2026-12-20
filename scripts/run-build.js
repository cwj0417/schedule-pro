const { join } = require('path')
const { rmSync } = require('fs')
const { rendererBuild } = require('./renderer')
const { mcpAppsBuild } = require('./mcp-apps')

const projRoot = join(__dirname, '..')

// Tauri 的 beforeBuildCommand: 只负责构建前端资源与 MCP 卡片,
// 真正的 Rust 编译与打包由 tauri build 完成
const runBuild = async () => {
    rmSync(join(projRoot, 'dist', 'renderer'), { recursive: true, force: true })

    // vite(rollup)打包 renderer 进程
    await rendererBuild()

    // vite 打包 MCP Apps 卡片, 输出单文件 HTML 到 dist/mcp-apps
    await mcpAppsBuild()
}

runBuild().catch((error) => {
    console.error(error)
    process.exit(1)
})
