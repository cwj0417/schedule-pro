// 通用主题监听组合式函数
import { ref, onMounted, onUnmounted } from 'vue'
import { apis } from '../api'

export function useThemeListener() {
  const currentTheme = ref('system')
  let messageListener: ((data: any) => void) | null = null

  const setupThemeListener = () => {
    const { onMessage, invoke } = apis

    messageListener = ({ type, value }: any) => {
      if (type === 'themeChanged') {
        currentTheme.value = value
      }
    }

    onMessage(messageListener)

    // 获取初始主题
    invoke('getTheme').then((theme: string) => {
      if (theme) {
        currentTheme.value = theme
      }
    }).catch((error) => {
      console.error('获取主题设置失败:', error)
    })
  }

  onMounted(() => {
    setupThemeListener()
  })

  return {
    currentTheme
  }
}
