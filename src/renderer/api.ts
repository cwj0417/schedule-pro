// 渲染层与 Tauri 后端通信的统一封装: 保留原 window.apis 的调用形态, 页面代码改动最小
import { invoke as tauriInvoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { getCurrentWindow } from '@tauri-apps/api/window'

const call = async (cmd: string, args?: Record<string, any>) => {
    try {
        return await tauriInvoke(cmd, args)
    } catch (error: any) {
        // 统一成 Error, 页面里 err.message 的用法保持兼容
        const message = typeof error === 'string'
            ? error
            : (error?.message || JSON.stringify(error))
        throw new Error(message)
    }
}

const invokeHandlers: Record<string, (args: any[]) => Promise<any>> = {
    getUserPath: () => call('get_user_path'),
    getNotificationQ: () => call('get_notification_q'),
    getTheme: () => call('get_theme'),
    getVersion: () => call('get_version'),
    getHomeSections: () => call('get_home_sections'),
    setHomeSections: ([sections]) => call('set_home_sections', { sections }),
    getSearchHint: () => call('get_search_hint'),
    setSearchHint: ([visible]) => call('set_search_hint', { visible }),
    getWordWrap: () => call('get_word_wrap'),
    setWordWrap: ([enabled]) => call('set_word_wrap', { enabled }),
    getStickyMeta: ([id]) => call('get_sticky_meta', { id: String(id) }),
    getStickiesWithContent: () => call('get_stickies_with_content'),
    deleteStickyById: ([id]) => call('delete_sticky_by_id', { id: String(id) }),
    findStickyByFilePath: ([filePath]) => call('find_sticky_by_file_path', { filePath }),
    getFileModeSettings: () => call('get_file_mode_settings'),
    ensureFilePathInSettings: ([filePath]) => call('ensure_file_path_in_settings', { filePath }),
    readFileContent: ([filePath]) => call('read_file_content', { filePath }),
    writeFileContent: ([filePath, content]) => call('write_file_content', { filePath, content }),
    listFilesInDir: ([dirPath]) => call('list_files_in_dir', { dirPath }),
    showOpenFileDialog: ([options]) => call('show_open_file_dialog', { options }),
    showFolderDialog: ([options]) => call('show_folder_dialog', { options }),
    exportData: () => call('export_data'),
    importData: () => call('import_data'),
    createBackup: () => call('create_backup'),
    restoreData: () => call('restore_data'),
    checkBackupStatus: () => call('check_backup_status'),
    setAutoBackup: ([enabled]) => call('set_auto_backup', { enabled }),
    getAutoBackup: () => call('get_auto_backup'),
    getMcpStatus: () => call('get_mcp_status'),
    setMcpEnabled: ([enabled]) => call('set_mcp_enabled', { enabled }),
    setMcpStrictMention: ([enabled]) => call('set_mcp_strict_mention', { enabled }),
    executeFileModeCommand: ([command, filePath]) => call('execute_file_mode_command', { command, filePath }),
    readUserData: ([name]) => call('read_user_data', { name }),
    writeUserData: ([name, value]) => call('write_user_data', { name, value }),
    writeBinaryFile: ([path, dataBase64]) => call('write_binary_file', { path, dataBase64 }),
    removeFile: ([path]) => call('remove_file', { path }),
    ensureDir: ([path]) => call('ensure_dir', { path }),
    readImageDataUrl: ([path]) => call('read_image_data_url', { path }),
    showCurrentWindow: () => call('show_current_window'),
    startWindowDrag: () => call('start_window_drag'),
    setTransparentInteractiveRects: ([rects]) => call('set_transparent_interactive_rects', { rects }),
}

const sendHandlers: Record<string, (args: any[]) => Promise<any>> = {
    setShortCut: ([payload]) => call('set_shortcut', { windowName: payload.window, key: payload.key }),
    removeShortCut: ([payload]) => call('remove_shortcut', { key: payload.key }),
    checkforupdate: () => call('check_for_update'),
    installCachedUpdate: ([version]) => call('install_cached_update', { version: version ?? null }),
    openReleasePage: ([version]) => call('open_release_page', { version: version ?? null }),
    setTheme: ([theme]) => call('set_theme', { theme }),
    addCountDown: ([payload]) => call('add_count_down', { cd: payload.cd, content: payload.content }),
    removeCountDown: ([id]) => call('remove_count_down', { id: String(id) }),
    showTimerWidgetMenu: () => call('show_timer_widget_menu'),
    timerWidgetDragStart: () => call('timer_widget_drag_start'),
    timerWidgetDragEnd: () => Promise.resolve(),
    hideWindow: () => call('close_current_window'),
    toggleFullscreen: () => call('toggle_fullscreen'),
    setPin: ([isPin]) => call('set_pin', { isPin }),
    setTransparent: ([isTransparent]) => call('set_transparent', { isTransparent }),
    resizeStickyForFileMode: ([isFileMode]) => call('resize_sticky_for_file_mode', { isFileMode }),
    setStickyTitle: ([payload]) => call('set_sticky_title', { key: String(payload.key), val: payload.val }),
    getStickiesConfig: () => call('get_stickies_config'),
    openSticky: ([id]) => call('open_sticky', { id: String(id) }),
    createSticky: () => call('create_sticky'),
    toTop: ([id]) => call('to_top', { id: String(id) }),
    changeStickyColor: ([payload]) => call('change_sticky_color', { stickyId: String(payload.stickyId), color: String(payload.color) }),
    deleteSticky: ([id]) => call('delete_sticky', { id: String(id) }),
    openSettingsWindow: () => call('open_settings_window'),
    setFileModeSettings: ([paths]) => call('set_file_mode_settings', { paths }),
}

const invoke = (channel: string, ...args: any[]): Promise<any> => {
    const handler = invokeHandlers[channel]
    if (!handler) return Promise.reject(new Error(`unknown invoke channel: ${channel}`))
    return handler(args)
}

const send = (channel: string, ...args: any[]) => {
    const handler = sendHandlers[channel]
    if (!handler) {
        console.warn('[api] unknown send channel:', channel)
        return
    }
    Promise.resolve(handler(args)).catch((error) => {
        console.error(`[api] send ${channel} failed:`, error)
    })
}

type MessageListener = (message: any) => void
const listeners = new Set<MessageListener>()
let listening = false

const ensureListening = () => {
    if (listening) return
    listening = true
    listen('message', (event) => {
        const payload = event.payload
        listeners.forEach((fn) => {
            try {
                fn(payload)
            } catch (error) {
                console.error('[api] message listener error:', error)
            }
        })
    }, {
        // 默认 target 为 Any 时 Tauri 的定向 emit 也会命中所有窗口, 这里绑定当前窗口 label
        target: getCurrentWindow().label,
    }).catch((error) => {
        listening = false
        console.error('[api] listen message failed:', error)
    })
}

const onMessage = (fn: MessageListener) => {
    ensureListening()
    listeners.add(fn)
    return () => {
        listeners.delete(fn)
    }
}

const join = (...parts: string[]) => parts
    .filter((part) => part !== undefined && part !== null && part !== '')
    .join('/')
    .replace(/\/+/g, '/')

const copyText = (text: string) => {
    call('copy_text', { text: String(text ?? '') }).catch((error) => {
        console.error('[api] copy text failed:', error)
    })
}

const openUrl = (url: string) => call('open_url', { url }).catch((error) => {
    console.error('[api] open url failed:', error)
})

const platform = typeof navigator !== 'undefined' && /mac/i.test(navigator.platform || navigator.userAgent)
    ? 'darwin'
    : 'win32'

export const apis = {
    invoke,
    send,
    onMessage,
    copyText,
    openUrl,
    platform,
    join,
}
