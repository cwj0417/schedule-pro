const { join } = require('path')
const { readdirSync } = require('fs')

const entries = readdirSync(join(__dirname, '../src/renderer')).filter(f => f.endsWith('.html'))
    .map(f => join(__dirname, '../src/renderer', f))

const configFile = join(__dirname, '..', 'vite.config.mjs')

const rendererBuild = async () => {
    const { build } = await import('vite')
    await build({
        configFile,
        base: '',
        build: {
            rollupOptions: {
                input: entries,
            },
            outDir: join(__dirname, '..', 'dist', 'renderer'),
        },
        mode: 'production',
    })
}

module.exports = {
    rendererBuild,
}
