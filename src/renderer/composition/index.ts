import { watch, ref, toRaw, onMounted, onUnmounted } from 'vue'

import { notification } from "../../type";
import { apis } from "../api";

const { invoke, onMessage } = apis

const useUserData = (name = 'main', init = {}, extraEffect: any = null, gotData: any = () => { }) => {
    let userData = ref<any>(init)
    invoke('readUserData', name)
        .then((data: any) => {
            if (data !== null && data !== undefined) {
                userData.value = data
            } else {
                invoke('writeUserData', name, init)
            }
            gotData();
            // 其他进程(如 MCP 服务)改写数据后, 从磁盘重新载入
            onMessage(({ type, value }: any) => {
                if (type === 'userDataChanged' && value === name) {
                    invoke('readUserData', name)
                        .then((next: any) => {
                            if (next !== null && next !== undefined) userData.value = next
                        })
                        .catch((error: any) => console.error('reload user data failed', name, error))
                }
            })
            watch(userData, val => {
                invoke('writeUserData', name, toRaw(val)).catch((error: any) => {
                    console.error('write user data failed', name, error)
                })
                extraEffect?.(toRaw(val))
            }, { deep: true })
        })
        .catch((error: any) => {
            console.error('read user data failed', name, error)
            gotData();
        })

    return userData
}

const useTimer = () => {
    let timers: any = ref([]);
    let timerHandler: ReturnType<typeof setInterval> | null = null;

    // 每秒重新拉取一次队列: 迟到创建的倒计时也能立即出现, 且已删除/已结束的会及时消失
    const tick = () => {
        invoke("getNotificationQ")
            .then((messageQ: notification[]) => {
                const now = Date.now();
                timers.value = messageQ
                    .map((item) => ({
                        id: item.id,
                        content: item.content,
                        last: Math.round((item.end - item.createTime) / 1000),
                        percent: (item.end - now) / (item.end - item.createTime),
                        remain: Math.round((item.end - now) / 1000),
                        fromMcp: item.fromMcp === true,
                    }))
                    .filter((i) => i.remain > 0);
            });
    };

    const stop = () => {
        if (timerHandler) clearInterval(timerHandler);
        timerHandler = null;
    };

    const fetchTimers = () => {
        stop();
        tick();
        timerHandler = setInterval(tick, 1000);
    };

    // 窗口被遮挡/隐藏时渲染进程的定时器会被节流, 重新可见时立即刷新一次, 避免进度停在旧值
    const refreshWhenVisible = () => {
        if (!document.hidden) tick();
    };

    let offMessage: (() => void) | null = null;
    onMounted(() => {
        fetchTimers();
        // Rust 每秒主动推送 timerTick, 避免失焦时 WKWebView 节流 setInterval 导致小球停走
        offMessage = onMessage(({ type }: any) => {
            if (type === 'timerTick') tick();
        });
        document.addEventListener("visibilitychange", refreshWhenVisible);
        window.addEventListener("focus", refreshWhenVisible);
    });
    onUnmounted(() => {
        stop();
        offMessage?.();
        document.removeEventListener("visibilitychange", refreshWhenVisible);
        window.removeEventListener("focus", refreshWhenVisible);
    });
    return {
        timers,
        fetchTimers,
    }
}

const getBg = (idOrCustom: string) => {
    return idOrCustom.length === 1 ? `var(--sticky-${idOrCustom})` : idOrCustom
}

export {
    useUserData,
    useTimer,
    getBg,
}
