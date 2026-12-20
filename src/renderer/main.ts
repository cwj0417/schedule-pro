import { createApp, h, defineComponent } from 'vue'
import { createRouter, createWebHashHistory, RouterView, RouteRecordRaw } from 'vue-router'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { apis } from './api'
import Home from './home/Index.vue'
import Timer from './timer/Index.vue'
import TimerWidget from './timer/Widget.vue'
import Schedule from './schedule/Index.vue'
import Inspiration from './inspiration/Index.vue'
import Stickies from './stickies/Index.vue'
import StickiesList from './stickiesList/Index.vue'
import Settings from './settings/Index.vue'
import { applyTheme, setupSystemThemeListener } from './utils/theme'
import './css/tailwind.css'
import './css/index.less'

const { invoke, onMessage } = apis

// 所有窗口都加载同一个 index.html, 通过窗口 label 决定初始路由
const resolveInitialRoute = () => {
    let label = ''
    try {
        label = getCurrentWindow().label
    } catch (e) { }
    if (label === 'timer-widget') return '#/timer-widget'
    if (label === 'settings') return '#/settings'
    if (label.startsWith('sticky-')) return `#/stickies?id=${label.slice('sticky-'.length)}`
    const initial = (window as any).__INITIAL_ROUTE__
    if (typeof initial === 'string' && initial) return initial
    if (location.hash && location.hash !== '#') return location.hash
    return '#/home'
}

const initialRoute = resolveInitialRoute()
if (location.hash !== initialRoute) {
    history.replaceState(null, '', `${location.pathname}${location.search}${initialRoute}`)
}

const App = defineComponent({
    render () {
        return h(RouterView)
    }
})

const routes: RouteRecordRaw[] = [
    { path: '/', redirect: '/home' },
    { path: '/home', component: Home },
    { path: '/timer', component: Timer },
    { path: '/timer-widget', component: TimerWidget },
    { path: '/schedule', component: Schedule },
    { path: '/inspiration', component: Inspiration },
    { path: '/stickies', component: Stickies },
    { path: '/stickies-list', component: StickiesList },
    { path: '/settings', component: Settings },
    { path: '/:pathMatch(.*)*', redirect: '/home' },
]

const router = createRouter({
    history: createWebHashHistory(),
    routes,
})

const app = createApp(App)

// 全局"从鼠标位置快速展开"的 hover 效果, 任何带 .hover-fill 的元素自动生效
document.addEventListener('pointerover', (event) => {
    const target = event.target as HTMLElement | null
    const el = target && typeof target.closest === 'function' ? target.closest('.hover-fill') as HTMLElement | null : null
    if (!el || el.contains(event.relatedTarget as Node)) return
    // 已经在展开中就不再重新取点, 避免在元素内部移动时动画被反复重置
    if (el.classList.contains('hover-fill-on')) return
    const rect = el.getBoundingClientRect()
    el.style.setProperty('--hover-x', `${event.clientX - rect.left}px`)
    el.style.setProperty('--hover-y', `${event.clientY - rect.top}px`)
    el.classList.add('hover-fill-on')
})
document.addEventListener('pointerout', (event) => {
    const target = event.target as HTMLElement | null
    const el = target && typeof target.closest === 'function' ? target.closest('.hover-fill') as HTMLElement | null : null
    if (!el || el.contains(event.relatedTarget as Node)) return
    el.classList.remove('hover-fill-on')
})

// 禁用 WebView 默认右键菜单, 让应用更接近原生; 组件自身的 contextmenu 处理不受影响
document.addEventListener('contextmenu', (event) => {
    event.preventDefault()
})

// 自定义拖拽区域: 替代 Electron 的 -webkit-app-region: drag
document.addEventListener('mousedown', (event) => {
    if (event.button !== 0 || event.detail > 1) return
    const target = event.target as HTMLElement | null
    if (!target || typeof target.closest !== 'function') return
    if (target.closest('.nodragable, .cm-editor')) return
    // 首页搜索框在旧版属于标题栏拖拽区域, 显式标记后同样可拖动窗口
    if (!target.closest('.drag-input') && target.closest('input, textarea, select, button, a, [contenteditable="true"]')) return
    const dragTarget = target.closest('.dragable, .page-name, .title-drag, [data-tauri-drag-region], .page-title')
    if (!dragTarget) return
    // 详情页标题栏整体不拖拽, 只有标题文字和右侧空白区域可拖拽
    if (dragTarget.classList.contains('page-title') && dragTarget.closest('.detail-page')) return
    invoke('startWindowDrag').catch(() => { })
})

app.directive('focus', { // 因为场景比较单一, 先不考虑removeEventListener. 如果需要做, 可以先写个方法和变量, 方法是调用变量的. mounted设置变量, 以达到remove方法.
    mounted(el) {
        el.focus()
        window.addEventListener("focus", () => {
            el.focus()
        })
    }
})
app.use(router)

// 全局主题管理
let currentTheme = 'system'
let cleanupSystemListener: (() => void) | null = null

// 监听主题变化事件
onMessage(({ type, value }: any) => {
  if (type === 'themeChanged') {
    currentTheme = value
    applyTheme(value)
    
    // 清理旧的系统主题监听器
    if (cleanupSystemListener) {
      cleanupSystemListener()
    }
    
    // 设置新的系统主题监听器
    cleanupSystemListener = setupSystemThemeListener(value)
  }
})

// 初始化主题
const initializeTheme = async () => {
  try {
    const theme = await invoke('getTheme')
    if (theme) {
      currentTheme = theme
      applyTheme(theme)
      cleanupSystemListener = setupSystemThemeListener(theme)
    }
  } catch (error) {
    console.error('获取主题设置失败:', error)
    // 默认使用系统主题
    applyTheme('system')
    cleanupSystemListener = setupSystemThemeListener('system')
  }
}

// 初始化应用
initializeTheme().then(() => {
  app.mount('#app')
  // 窗口在 Rust 侧以隐藏状态创建, 渲染完成后再显示, 避免白屏闪烁
  invoke('showCurrentWindow').catch(() => { })
})
