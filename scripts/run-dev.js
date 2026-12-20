const { join } = require('path')
const { rmSync } = require('fs')
const { mcpAppsBuild } = require('./mcp-apps')

const projRoot = join(__dirname, '..')

// Tauri 的 beforeDevCommand: 构建 MCP 卡片并启动 Vite 开发服务器
const runDev = async () => {
    rmSync(join(projRoot, 'dist', 'renderer'), { recursive: true, force: true })
    await mcpAppsBuild()

    const { createServer } = await import('vite')
    const server = await createServer({
        configFile: join(projRoot, 'vite.config.mjs'),
        server: {
            port: 1420,
            strictPort: true,
        },
    })
    await server.listen()
    server.printUrls()
}

runDev().catch((error) => {
    console.error(error)
    process.exit(1)
})
