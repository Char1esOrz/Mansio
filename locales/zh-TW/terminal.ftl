# 終端機檢視與應用選單（zh-TW）。

## Menu

menu-quit = 結束 Mansio
menu-copy = 複製
menu-paste = 貼上

## Terminal

terminal-exited =
    { $code ->
        [unknown] 程式已結束。
       *[other] 程式已結束，結束碼 { $code }。
    }
terminal-spawn-failed = 無法啟動「{ $program }」：{ $error }

## Menu bar

menu-settings = 設定…
menu-hide = 隱藏 Mansio
menu-hide-others = 隱藏其他
menu-show-all = 全部顯示
menu-file = 檔案
menu-new-session = 新增工作階段…
menu-quick-switch = 切換工作階段…
menu-open-file = 開啟檔案…
menu-toggle-pin = 置頂或取消置頂
menu-close-tab = 關閉分頁
menu-reopen-tab = 重新開啟關閉的分頁
menu-find = 查詢…
menu-find-next = 查詢下一個
menu-find-previous = 查詢上一個
find-placeholder = 在此分頁中查詢
find-none = 無結果
menu-edit = 編輯
menu-session = 工作階段
menu-fork = 分叉工作階段
menu-rewind = 回退對話
menu-focus-composer = 聚焦輸入框
menu-refresh = 重新整理工作階段清單
menu-view = 顯示
menu-toggle-cli = 切換對話 / CLI
menu-toggle-sidebar = 顯示/隱藏側欄
menu-toggle-timeline = 顯示/隱藏時間線
menu-side-chat = 側邊對話
menu-toggle-composer = 顯示/隱藏輸入框
menu-window = 視窗
menu-minimize = 最小化
menu-zoom = 縮放
menu-next-tab = 下一個分頁
menu-previous-tab = 上一個分頁
menu-next-waiting = 下一個待處理工作階段
file-finder-placeholder = 按名稱搜尋檔案…
file-finder-none = 沒有匹配的檔案
