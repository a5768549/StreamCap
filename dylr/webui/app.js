const state = {
  rooms: [],
  recordings: [],
  relayStatus: null,
  runtimeStatus: null,
  relayDirty: false,
  overlayDirty: false,
  wechatRelayStatus: null,
  wechatRelayDirty: false,
  activeRelayTab: "recording",
  selectedFile: null,
  taskId: null,
  taskTimer: null,
};

let currentLanguage = "zh-Hans";
let currentPage = "rooms";
let durationTimer = null;
let roomsTimer = null;
let relayAddressModalType = "relay";
const i18n = {
  "zh-Hans": {
    "common.all": "全部",
    "common.yes": "是",
    "common.no": "否",
    "common.has": "有",
    "common.none": "无",
    "nav.home": "主页",
    "nav.recordings": "录制列表",
    "nav.relay": "转播",
    "nav.settings": "设置",
    "nav.about": "说明",
    "page.rooms.title": "直播房间",
    "page.rooms.subtitle": "管理房间状态与录制监控",
    "page.recordings.title": "录制列表",
    "page.recordings.subtitle": "管理直播间与录制文件",
    "page.relay.title": "转播",
    "page.relay.subtitle": "管理本地直播流与弹幕叠层地址",
    "page.settings.title": "设置",
    "page.settings.subtitle": "语言与保存路径",
    "page.about.title": "说明",
    "page.about.subtitle": "项目简介与署名信息",
    "rooms.title": "直播房间",
    "rooms.desc": "管理房间状态与录制监控",
    "rooms.add": "添加主播",
    "rooms.header.name": "主播名",
    "rooms.header.id": "平台 / 房间",
    "rooms.header.state": "状态",
    "rooms.header.monitor": "录制",
    "rooms.header.important": "重要",
    "rooms.header.duration": "时长",
    "rooms.header.actions": "操作",
    "recordings.title": "录制文件",
    "recordings.desc": "选择文件并生成弹幕样式",
    "recordings.openFolder": "打开文件夹",
    "recordings.refresh": "刷新文件",
    "recordings.emptyTitle": "请选择文件",
    "recordings.emptyHint": "点击左侧文件查看弹幕状态",
    "recordings.status.xml": "弹幕 XML",
    "recordings.status.ass": "弹幕 ASS",
    "recordings.status.mp4": "成品 MP4",
    "engine.label": "导出引擎",
    "engine.auto": "自动选择",
    "engine.benchmark": "测速后导出（纯字）",
    "engine.native": "NV30 原生 · 聊天室",
    "engine.compat": "FFmpeg 兼容模式",
    "engine.hint": "NV30 支持纯字、表情与徽章；飘过使用 FFmpeg。测速结果保留至关闭程序。",
    "recordings.style.label": "样式",
    "recordings.style.chat": "聊天室（默认）",
    "recordings.style.chat_plain": "纯字",
    "recordings.style.chat_image": "聊天室（图标）",
    "recordings.style.chat_fx": "动态贴图与礼物 · NV30",
    "recordings.style.marquee": "飘过",
    "recordings.preview.label": "样式预览",
    "recordings.preview.chat1": "张三：欢迎来到直播间",
    "recordings.preview.chat2": "张三：今晚吃什么？",
    "recordings.preview.chat3": "李四：别忘了点个赞",
    "recordings.preview.chat4": "王五：打卡",
    "recordings.preview.chat5": "赵六：晚安",
    "recordings.preview.chat6": "孙七：666",
    "recordings.preview.marquee": "张三：欢迎来到直播间 · 李四：别忘了点个赞",
    "recordings.render": "生成弹幕视频",
    "recordings.delete.confirm": "确定删除 {name} 吗？相关弹幕文件也会一起删除。",
    "render.processing": "处理中...",
    "progress.idle": "进度：-",
    "progress.loading": "进度：处理中...",
    "progress.label": "进度：{percent}% · {phase}",
    "settings.title": "设置",
    "settings.desc": "语言与保存路径",
    "settings.language.title": "界面语言",
    "settings.language.desc": "选择 Web UI 显示语言（当前仅保存设置）。",
    "settings.language.zhHans": "简体中文",
    "settings.language.zhHant": "繁體中文",
    "settings.language.en": "English",
    "settings.path.title": "录制保存路径",
    "settings.path.desc": "新录制文件会保存到该目录。",
    "settings.path.choose": "选择",
    "settings.path.open": "打开",
    "settings.notification.test": "测试系统通知",
    "relay.title": "转播",
    "relay.desc": "管理本地直播流与弹幕叠层地址",
    "relay.settings.title": "转播设置",
    "relay.settings.desc": "启用后会把当前录制中的直播画面转成可供 OBS 使用的本地地址。",
    "relay.enable": "启用本地转播",
    "relay.overlay.enable": "启用弹幕叠层",
    "relay.bind": "绑定地址",
    "relay.bind.placeholder": "0.0.0.0",
    "relay.port": "端口",
    "relay.port.placeholder": "8090",
    "relay.url.video": "直播流地址",
    "relay.url.overlay": "弹幕叠层地址",
    "relay.url.format": "{url}",
    "relay.url.disabled": "未启用弹幕叠层服务",
    "relay.targets.title": "当前转播对象",
    "relay.targets.desc": "这里只显示当前正在录制的房间，以及它们的转播状态。",
    "relay.targets.empty": "当前没有正在录制的房间。",
    "relay.target.active": "转播中",
    "relay.target.idle": "未转播",
    "relay.target.duration": "录制时长",
    "relay.target.video": "直播流",
    "relay.target.overlay": "弹幕叠层",
    "relay.save": "保存转播设置",
    "settings.save": "保存设置",
    "about.hero.title": "关于本程序",
    "about.meta.ui": "UI版本：1.0.3",
    "about.meta.core": "内核版本：Rust 2.0.0-alpha.1",
    "about.meta.license": "开源许可证：MIT License",
    "about.intro.title": "软件简介",
    "about.intro.text":
      "一款专注于抖音直播录制与弹幕管理的桌面应用，结合 FFmpeg 与自动化流程，实现稳定录制、分段保存、弹幕合成与样式输出，方便统一管理直播素材。",
    "about.features.title": "功能亮点",
    "about.features.platforms": "支持主流平台",
    "about.features.custom": "自定义录制参数",
    "about.features.opensource": "开源 & 高效",
    "about.features.transcode": "自动转码",
    "about.features.notify": "直播状态推送",
    "about.dev.title": "开发者",
    "about.dev.you.name": "a5768549",
    "about.dev.you.role": "开发与维护",
    "about.actions.changelog": "查看更新",
    "about.actions.docs": "查看文档",
    "about.actions.check": "检查更新",
    "modal.add.title": "添加主播",
    "modal.add.subtitle": "支持抖音、快手、B站链接或房间号",
    "modal.add.name": "主播名",
    "modal.add.name.placeholder": "例如：张三",
    "modal.add.id": "链接或房间号",
    "modal.add.id.placeholder": "例如：https://live.kuaishou.com/u/xxx",
    "modal.add.monitor": "录制直播",
    "modal.add.important": "重要主播",
    "modal.add.cancel": "取消",
    "modal.add.confirm": "确认添加",
    "state.unmonitored": "未录制",
    "state.offline": "未直播",
    "state.live": "开播中",
    "state.recording": "正在录制",
    "toast.add.missing": "请填写直播间链接或房间号",
    "toast.added": "主播已添加",
    "toast.add.fail": "添加失败",
    "toast.call.fail": "调用失败，请查看日志",
    "toast.task.started": "已开始生成，请稍候...",
    "toast.task.unknown": "任务状态未知",
    "toast.render.success": "弹幕视频生成成功",
    "toast.relay.saved": "转播设置已保存",
    "toast.relay.failed": "转播设置保存失败",
    "toast.settings.saved": "设置已保存",
    "toast.settings.failed": "保存失败",
    "toast.notification.sent": "已发送测试通知",
    "toast.notification.failed": "系统通知不可用",
    "toast.delete.success": "已删除录制文件",
    "toast.delete.fail": "删除失败",
    "error.no_xml": "未找到弹幕文件",
    "error.exists": "成品已存在，未覆盖",
    "error.ffmpeg_failed": "ffmpeg 转码失败",
    "error.ffmpeg_not_found": "未找到 ffmpeg",
    "error.ass_failed": "弹幕样式生成失败",
    "error.burn_failed": "合成失败，请查看日志",
    "error.unknown": "生成失败，请查看日志",
    "error.add.duplicate": "房间已存在",
    "error.add.web_rid": "Web_Rid 需为数字",
  },
  "zh-Hant": {
    "common.all": "全部",
    "common.yes": "是",
    "common.no": "否",
    "common.has": "有",
    "common.none": "無",
    "nav.home": "主頁",
    "nav.recordings": "錄製列表",
    "nav.relay": "轉播",
    "nav.settings": "設定",
    "nav.about": "說明",
    "page.rooms.title": "直播房間",
    "page.rooms.subtitle": "管理房間狀態與錄製監控",
    "page.recordings.title": "錄製列表",
    "page.recordings.subtitle": "管理直播間與錄製檔案",
    "page.relay.title": "轉播",
    "page.relay.subtitle": "管理本地直播流與彈幕疊層位址",
    "page.settings.title": "設定",
    "page.settings.subtitle": "語言與保存路徑",
    "page.about.title": "說明",
    "page.about.subtitle": "專案簡介與署名資訊",
    "rooms.title": "直播房間",
    "rooms.desc": "管理房間狀態與錄製監控",
    "rooms.add": "添加主播",
    "rooms.header.name": "主播名",
    "rooms.header.id": "平台 / 房間",
    "rooms.header.state": "狀態",
    "rooms.header.monitor": "錄製",
    "rooms.header.important": "重要",
    "rooms.header.duration": "時長",
    "rooms.header.actions": "操作",
    "recordings.title": "錄製檔案",
    "recordings.desc": "選擇檔案並生成彈幕樣式",
    "recordings.openFolder": "開啟資料夾",
    "recordings.refresh": "刷新檔案",
    "recordings.emptyTitle": "請選擇檔案",
    "recordings.emptyHint": "點擊左側檔案查看彈幕狀態",
    "recordings.status.xml": "彈幕 XML",
    "recordings.status.ass": "彈幕 ASS",
    "recordings.status.mp4": "成品 MP4",
    "engine.label": "匯出引擎",
    "engine.auto": "自動選擇",
    "engine.benchmark": "測速後匯出（純字）",
    "engine.native": "NV30 原生 · 聊天室",
    "engine.compat": "FFmpeg 相容模式",
    "engine.hint": "NV30 支援純字、表情與徽章；跑馬燈使用 FFmpeg。測速結果保留至關閉程式。",
    "recordings.style.label": "樣式",
    "recordings.style.chat": "聊天室（預設）",
    "recordings.style.chat_plain": "純字",
    "recordings.style.chat_image": "聊天室（圖標）",
    "recordings.style.chat_fx": "動態貼圖與禮物 · NV30",
    "recordings.style.marquee": "飄過",
    "recordings.preview.label": "樣式預覽",
    "recordings.preview.chat1": "張三：歡迎來到直播間",
    "recordings.preview.chat2": "張三：今晚吃什麼？",
    "recordings.preview.chat3": "李四：別忘了點個讚",
    "recordings.preview.chat4": "王五：打卡",
    "recordings.preview.chat5": "趙六：晚安",
    "recordings.preview.chat6": "孫七：666",
    "recordings.preview.marquee": "張三：歡迎來到直播間 · 李四：別忘了點個讚",
    "recordings.render": "生成彈幕影片",
    "recordings.delete.confirm": "確定刪除 {name} 嗎？相關彈幕檔案也會一起刪除。",
    "render.processing": "處理中...",
    "progress.idle": "進度：-",
    "progress.loading": "進度：處理中...",
    "progress.label": "進度：{percent}% · {phase}",
    "settings.title": "設定",
    "settings.desc": "語言與保存路徑",
    "settings.language.title": "介面語言",
    "settings.language.desc": "選擇 Web UI 顯示語言（目前僅保存設定）。",
    "settings.language.zhHans": "简体中文",
    "settings.language.zhHant": "繁體中文",
    "settings.language.en": "English",
    "settings.path.title": "錄製保存路徑",
    "settings.path.desc": "新錄製檔案會保存到該目錄。",
    "settings.path.choose": "選擇",
    "settings.path.open": "開啟",
    "settings.notification.test": "測試系統通知",
    "relay.title": "轉播",
    "relay.desc": "管理本地直播流與彈幕疊層位址",
    "relay.settings.title": "轉播設定",
    "relay.settings.desc": "啟用後會把目前錄製中的直播畫面轉成可供 OBS 使用的本地位址。",
    "relay.enable": "啟用本地轉播",
    "relay.overlay.enable": "啟用彈幕疊層",
    "relay.bind": "綁定位址",
    "relay.bind.placeholder": "0.0.0.0",
    "relay.port": "埠",
    "relay.port.placeholder": "8090",
    "relay.url.video": "直播流位址",
    "relay.url.overlay": "彈幕疊層位址",
    "relay.url.format": "{url}",
    "relay.url.disabled": "未啟用彈幕疊層服務",
    "relay.targets.title": "目前轉播對象",
    "relay.targets.desc": "這裡只顯示目前正在錄製的房間，以及它們的轉播狀態。",
    "relay.targets.empty": "目前沒有正在錄製的房間。",
    "relay.target.active": "轉播中",
    "relay.target.idle": "未轉播",
    "relay.target.duration": "錄製時長",
    "relay.target.video": "直播流",
    "relay.target.overlay": "彈幕疊層",
    "relay.save": "保存轉播設定",
    "settings.save": "保存設定",
    "about.hero.title": "關於本程式",
    "about.meta.ui": "UI版本：1.0.3",
    "about.meta.core": "核心版本：Rust 2.0.0-alpha.1",
    "about.meta.license": "開源授權：MIT License",
    "about.intro.title": "軟體簡介",
    "about.intro.text":
      "一款專注於抖音直播錄製與彈幕管理的桌面應用，結合 FFmpeg 與自動化流程，實現穩定錄製、分段保存、彈幕合成與樣式輸出，方便統一管理直播素材。",
    "about.features.title": "功能亮點",
    "about.features.platforms": "支援主流平台",
    "about.features.custom": "自訂錄製參數",
    "about.features.opensource": "開源 & 高效",
    "about.features.transcode": "自動轉碼",
    "about.features.notify": "直播狀態推送",
    "about.dev.title": "開發者",
    "about.dev.you.name": "a5768549",
    "about.dev.you.role": "開發與維護",
    "about.actions.changelog": "查看更新",
    "about.actions.docs": "查看文件",
    "about.actions.check": "檢查更新",
    "modal.add.title": "添加主播",
    "modal.add.subtitle": "支援抖音、快手、B站連結或房間號",
    "modal.add.name": "主播名",
    "modal.add.name.placeholder": "例如：張三",
    "modal.add.id": "連結或房間號",
    "modal.add.id.placeholder": "例如：https://live.kuaishou.com/u/xxx",
    "modal.add.monitor": "錄製直播",
    "modal.add.important": "重要主播",
    "modal.add.cancel": "取消",
    "modal.add.confirm": "確認添加",
    "state.unmonitored": "未錄製",
    "state.offline": "未直播",
    "state.live": "開播中",
    "state.recording": "正在錄製",
    "toast.add.missing": "請填寫直播間連結或房間號",
    "toast.added": "主播已添加",
    "toast.add.fail": "添加失敗",
    "toast.call.fail": "呼叫失敗，請查看日誌",
    "toast.task.started": "已開始生成，請稍候...",
    "toast.task.unknown": "任務狀態未知",
    "toast.render.success": "彈幕影片生成成功",
    "toast.relay.saved": "轉播設定已保存",
    "toast.relay.failed": "轉播設定保存失敗",
    "toast.settings.saved": "設定已保存",
    "toast.settings.failed": "保存失敗",
    "toast.notification.sent": "已送出測試通知",
    "toast.notification.failed": "系統通知不可用",
    "toast.delete.success": "已刪除錄製檔案",
    "toast.delete.fail": "刪除失敗",
    "error.no_xml": "未找到彈幕檔案",
    "error.exists": "成品已存在，未覆蓋",
    "error.ffmpeg_failed": "ffmpeg 轉碼失敗",
    "error.ffmpeg_not_found": "未找到 ffmpeg",
    "error.ass_failed": "彈幕樣式生成失敗",
    "error.burn_failed": "合成失敗，請查看日誌",
    "error.unknown": "生成失敗，請查看日誌",
    "error.add.duplicate": "房間已存在",
    "error.add.web_rid": "Web_Rid 需為數字",
  },
  en: {
    "common.all": "All",
    "common.yes": "Yes",
    "common.no": "No",
    "common.has": "Yes",
    "common.none": "No",
    "nav.home": "Home",
    "nav.recordings": "Recordings",
    "nav.relay": "Relay",
    "nav.settings": "Settings",
    "nav.about": "About",
    "page.rooms.title": "Live Rooms",
    "page.rooms.subtitle": "Manage room status and recording",
    "page.recordings.title": "Recordings",
    "page.recordings.subtitle": "Manage rooms and recorded files",
    "page.relay.title": "Relay",
    "page.relay.subtitle": "Manage local stream relay and danmu overlay URLs",
    "page.settings.title": "Settings",
    "page.settings.subtitle": "Language and save path",
    "page.about.title": "About",
    "page.about.subtitle": "Project summary and credits",
    "rooms.title": "Live Rooms",
    "rooms.desc": "Manage room status and recording",
    "rooms.add": "Add Room",
    "rooms.header.name": "Name",
    "rooms.header.id": "Platform / Room",
    "rooms.header.state": "Status",
    "rooms.header.monitor": "Record",
    "rooms.header.important": "Priority",
    "rooms.header.duration": "Duration",
    "rooms.header.actions": "Actions",
    "recordings.title": "Recordings",
    "recordings.desc": "Pick a file and render danmu styles",
    "recordings.openFolder": "Open Folder",
    "recordings.refresh": "Refresh",
    "recordings.emptyTitle": "Select a file",
    "recordings.emptyHint": "Click a file on the left to view danmu status",
    "recordings.status.xml": "Danmu XML",
    "recordings.status.ass": "Danmu ASS",
    "recordings.status.mp4": "Output MP4",
    "engine.label": "Export engine",
    "engine.auto": "Automatic",
    "engine.benchmark": "Benchmark & export (plain)",
    "engine.native": "NV30 GPU · Chat",
    "engine.compat": "FFmpeg compatibility",
    "engine.hint": "NV30 supports plain text, emoji and badges. Marquee uses FFmpeg. Benchmark scores last until exit.",
    "recordings.style.label": "Style",
    "recordings.style.chat": "Chat (Default)",
    "recordings.style.chat_plain": "Plain Text",
    "recordings.style.chat_image": "Chat (Badges)",
    "recordings.style.chat_fx": "Animated stickers & gifts · NV30",
    "recordings.style.marquee": "Marquee",
    "recordings.preview.label": "Style Preview",
    "recordings.preview.chat1": "Alex: Welcome to the stream",
    "recordings.preview.chat2": "Alex: What's for dinner?",
    "recordings.preview.chat3": "Ben: Don't forget to like",
    "recordings.preview.chat4": "Chris: Check-in",
    "recordings.preview.chat5": "Dana: Good night",
    "recordings.preview.chat6": "Evan: 666",
    "recordings.preview.marquee": "Alex: Welcome · Ben: Don't forget to like",
    "recordings.render": "Render Danmu Video",
    "recordings.delete.confirm": "Delete {name}? Related danmu files will also be removed.",
    "render.processing": "Processing...",
    "progress.idle": "Progress: -",
    "progress.loading": "Progress: processing...",
    "progress.label": "Progress: {percent}% · {phase}",
    "settings.title": "Settings",
    "settings.desc": "Language and save path",
    "settings.language.title": "UI Language",
    "settings.language.desc": "Choose the Web UI language (settings only).",
    "settings.language.zhHans": "Simplified Chinese",
    "settings.language.zhHant": "Traditional Chinese",
    "settings.language.en": "English",
    "settings.path.title": "Save Path",
    "settings.path.desc": "New recordings will be saved here.",
    "settings.path.choose": "Choose",
    "settings.path.open": "Open",
    "settings.notification.test": "Test System Notification",
    "relay.title": "Relay",
    "relay.desc": "Manage local stream relay and danmu overlay URLs",
    "relay.settings.title": "Relay Settings",
    "relay.settings.desc": "When enabled, the current recording stream is exposed as a local URL for OBS.",
    "relay.enable": "Enable local relay",
    "relay.overlay.enable": "Enable danmu overlay",
    "relay.bind": "Bind Address",
    "relay.bind.placeholder": "0.0.0.0",
    "relay.port": "Port",
    "relay.port.placeholder": "8090",
    "relay.url.video": "Video Relay URL",
    "relay.url.overlay": "Danmu Overlay URL",
    "relay.url.format": "{url}",
    "relay.url.disabled": "Danmu overlay service is disabled",
    "relay.targets.title": "Current Relay Targets",
    "relay.targets.desc": "This list shows rooms that are currently recording and their relay status.",
    "relay.targets.empty": "No room is recording right now.",
    "relay.target.active": "Relaying",
    "relay.target.idle": "Not relaying",
    "relay.target.duration": "Recording Time",
    "relay.target.video": "Video Stream",
    "relay.target.overlay": "Danmu Overlay",
    "relay.save": "Save Relay Settings",
    "settings.save": "Save Settings",
    "about.hero.title": "About This App",
    "about.meta.ui": "UI Version: 1.0.3",
    "about.meta.core": "Core Version: Rust 2.0.0-alpha.1",
    "about.meta.license": "License: MIT License",
    "about.intro.title": "Overview",
    "about.intro.text":
      "A desktop tool focused on Douyin live recording and danmu management. It integrates FFmpeg and automated workflows to deliver stable recording, segment saving, danmu burn-in, and style rendering.",
    "about.features.title": "Highlights",
    "about.features.platforms": "Mainstream platform support",
    "about.features.custom": "Custom recording settings",
    "about.features.opensource": "Open-source & efficient",
    "about.features.transcode": "Automatic transcoding",
    "about.features.notify": "Live status alerts",
    "about.dev.title": "Developers",
    "about.dev.you.name": "a5768549",
    "about.dev.you.role": "Developer & Maintainer",
    "about.actions.changelog": "Changelog",
    "about.actions.docs": "Documentation",
    "about.actions.check": "Check Updates",
    "modal.add.title": "Add Room",
    "modal.add.subtitle": "Supports Douyin, Kuaishou, and Bilibili links or room ids",
    "modal.add.name": "Room Name",
    "modal.add.name.placeholder": "e.g. Alex",
    "modal.add.id": "Link or Room ID",
    "modal.add.id.placeholder": "e.g. https://live.bilibili.com/12345",
    "modal.add.monitor": "Record Live",
    "modal.add.important": "Priority",
    "modal.add.cancel": "Cancel",
    "modal.add.confirm": "Add",
    "state.unmonitored": "Not recording",
    "state.offline": "Offline",
    "state.live": "Live",
    "state.recording": "Recording",
    "toast.add.missing": "Please enter a live room link or room id",
    "toast.added": "Room added",
    "toast.add.fail": "Failed to add",
    "toast.call.fail": "Request failed, see logs",
    "toast.task.started": "Rendering started...",
    "toast.task.unknown": "Task status unknown",
    "toast.render.success": "Danmu video rendered",
    "toast.relay.saved": "Relay settings saved",
    "toast.relay.failed": "Failed to save relay settings",
    "toast.settings.saved": "Settings saved",
    "toast.settings.failed": "Save failed",
    "toast.notification.sent": "Test notification sent",
    "toast.notification.failed": "System notification unavailable",
    "toast.delete.success": "Recording deleted",
    "toast.delete.fail": "Delete failed",
    "error.no_xml": "Danmu XML not found",
    "error.exists": "Output exists, not overwritten",
    "error.ffmpeg_failed": "ffmpeg failed",
    "error.ffmpeg_not_found": "ffmpeg not found",
    "error.ass_failed": "ASS generation failed",
    "error.burn_failed": "Burn-in failed",
    "error.unknown": "Render failed, see logs",
    "error.add.duplicate": "Room already exists",
    "error.add.web_rid": "Web_Rid must be numeric",
  },
};

Object.assign(i18n["zh-Hans"], {
  "relay.url.edit": "修改",
  "relay.modal.title.relay": "修改直播流地址",
  "relay.modal.title.overlay": "修改弹幕叠层地址",
  "relay.modal.subtitle": "修改绑定地址与端口",
  "relay.modal.cancel": "取消",
  "relay.modal.save": "保存",
});

Object.assign(i18n["zh-Hant"], {
  "relay.url.edit": "修改",
  "relay.modal.title.relay": "修改直播流地址",
  "relay.modal.title.overlay": "修改彈幕疊層地址",
  "relay.modal.subtitle": "修改綁定地址與連接埠",
  "relay.modal.cancel": "取消",
  "relay.modal.save": "保存",
});

Object.assign(i18n.en, {
  "relay.url.edit": "Edit",
  "relay.modal.title.relay": "Edit Video Relay URL",
  "relay.modal.title.overlay": "Edit Danmu Overlay URL",
  "relay.modal.subtitle": "Update the bind address and port.",
  "relay.modal.cancel": "Cancel",
  "relay.modal.save": "Save",
});

Object.assign(i18n["zh-Hans"], {
  "rooms.danmu": "录制弹幕",
  "rooms.header.platform": "平台",
  "rooms.header.room": "房间",
  "modal.add.platform": "平台",
  "platform.douyin": "抖音",
  "platform.kuaishou": "快手",
  "platform.bilibili": "B站",
});

Object.assign(i18n["zh-Hant"], {
  "rooms.danmu": "錄製彈幕",
  "rooms.header.platform": "平台",
  "rooms.header.room": "房間",
  "modal.add.platform": "平台",
  "platform.douyin": "抖音",
  "platform.kuaishou": "快手",
  "platform.bilibili": "B站",
});

Object.assign(i18n.en, {
  "rooms.danmu": "Record chat",
  "rooms.header.platform": "Platform",
  "rooms.header.room": "Room",
  "modal.add.platform": "Platform",
  "platform.douyin": "Douyin",
  "platform.kuaishou": "Kuaishou",
  "platform.bilibili": "Bilibili",
});

function t(key) {
  return i18n[currentLanguage]?.[key] || i18n["zh-Hans"][key] || key;
}

function applyLanguage(lang) {
  if (!i18n[lang]) {
    currentLanguage = "zh-Hans";
  } else {
    currentLanguage = lang;
  }
  document.documentElement.lang = currentLanguage;
  document.querySelectorAll("[data-i18n]").forEach((el) => {
    el.textContent = t(el.dataset.i18n);
  });
  document.querySelectorAll("[data-i18n-placeholder]").forEach((el) => {
    el.setAttribute("placeholder", t(el.dataset.i18nPlaceholder));
  });
  updatePageHeader();
}

function format(template, vars) {
  return template.replace(/\{(\w+)\}/g, (_, key) => vars[key] ?? "");
}

function buildRelayUrl(bind, port, path) {
  const safeBind = (bind || "").trim() || "127.0.0.1";
  const safePort = Number.isFinite(port) && port > 0 ? port : 8090;
  return `http://${safeBind}:${safePort}${path}`;
}

function relayUrlLabel(type) {
  if (currentLanguage === "en") {
    if (type === "local") return "Local";
    if (type === "lan") return "LAN";
    return "Address";
  }
  if (currentLanguage === "zh-Hant") {
    if (type === "local") return "本機位址";
    if (type === "lan") return "局域網位址";
    return "位址";
  }
  if (type === "local") return "本机地址";
  if (type === "lan") return "局域网地址";
  return "地址";
}

function renderRelayUrlEntries(entries, fallbackUrl = "-") {
  const list = Array.isArray(entries) && entries.length
    ? entries
    : [{ type: "custom", url: fallbackUrl }];
  return list.map((entry) => `
    <div class="relay-url-line">
      <span class="relay-url-kind">${escapeHtml(relayUrlLabel(entry.type))}</span>
      <span class="relay-url-text">${escapeHtml(entry.url || "-")}</span>
    </div>
  `).join("");
}

function updateRelayUrlPreview() {
  const urlEl = document.getElementById("relay-video-url");
  const overlayEl = document.getElementById("relay-overlay-url");
  if (!urlEl) return;
  const relayBind = state.relayStatus?.bind || "0.0.0.0";
  const relayPort = Number(state.relayStatus?.port) || 8090;
  const url = buildRelayUrl(relayBind, relayPort, "/live.flv");
  urlEl.innerHTML = renderRelayUrlEntries(state.relayStatus?.relay_urls, format(t("relay.url.format"), { url }));
  if (!overlayEl) return;
  const overlayBind = state.relayStatus?.overlay_bind || "127.0.0.1";
  const overlayPort = Number(state.relayStatus?.overlay_port) || 8091;
  const overlayUrl = buildRelayUrl(overlayBind, overlayPort, "/overlay");
  overlayEl.innerHTML = state.relayStatus?.overlay_url
    ? renderRelayUrlEntries(state.relayStatus?.overlay_urls, format(t("relay.url.format"), { url: overlayUrl }))
    : t("relay.url.disabled");
}

function formatDuration(totalSeconds) {
  if (!Number.isFinite(totalSeconds) || totalSeconds < 0) {
    return "-";
  }
  const seconds = Math.floor(totalSeconds);
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  const remain = seconds % 60;
  if (hours > 0) {
    return `${hours}:${String(minutes).padStart(2, "0")}:${String(remain).padStart(2, "0")}`;
  }
  return `${String(minutes).padStart(2, "0")}:${String(remain).padStart(2, "0")}`;
}

function escapeHtml(value) {
  return String(value ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

const platformMeta = {
  douyin: { key: "platform.douyin", logo: "assets/platforms/douyin.svg" },
  kuaishou: { key: "platform.kuaishou", logo: "assets/platforms/kuaishou.svg" },
  bilibili: { key: "platform.bilibili", logo: "assets/platforms/bilibili.svg" },
};

function normalizePlatform(platform) {
  const value = String(platform || "douyin").toLowerCase();
  return platformMeta[value] ? value : "douyin";
}

function platformName(platform) {
  const key = normalizePlatform(platform);
  return t(platformMeta[key].key);
}

function renderPlatformBadge(platform) {
  const key = normalizePlatform(platform);
  const name = escapeHtml(platformName(key));
  const logo = escapeHtml(platformMeta[key].logo);
  return `
    <span class="platform-badge" title="${name}" aria-label="${name}">
      <img src="${logo}" alt="" />
      <span>${name}</span>
    </span>
  `;
}

function translateRoomState(state) {
  const map = {
    未录制: "state.unmonitored",
    未直播: "state.offline",
    开播中: "state.live",
    正在录制: "state.recording",
  };
  const key = map[state];
  return key ? t(key) : state;
}

function getRoomStateClass(state) {
  if (state === "正在录制") return "recording";
  if (state === "开播中") return "live";
  if (state === "未直播") return "offline";
  return "idle";
}

function localizeAddRoomError(error) {
  if (!error) return t("toast.add.fail");
  if (error === "empty") return t("toast.add.missing");
  if (error === "房间已存在") return t("error.add.duplicate");
  if (error === "unsupported") return t("toast.add.fail");
  if (error === "Web_Rid 需为数字") return t("error.add.web_rid");
  return error;
}

const pageMeta = {
  rooms: {
    title: "page.rooms.title",
    subtitle: "page.rooms.subtitle",
  },
  recordings: {
    title: "page.recordings.title",
    subtitle: "page.recordings.subtitle",
  },
  relay: {
    title: "page.relay.title",
    subtitle: "page.relay.subtitle",
  },
  settings: {
    title: "page.settings.title",
    subtitle: "page.settings.subtitle",
  },
  about: {
    title: "page.about.title",
    subtitle: "page.about.subtitle",
  },
};

function updatePageHeader() {
  const titleEl = document.getElementById("page-title");
  const subtitleEl = document.getElementById("page-subtitle");
  const meta = pageMeta[currentPage];
  if (!meta || !titleEl || !subtitleEl) return;
  titleEl.textContent = t(meta.title);
  subtitleEl.textContent = t(meta.subtitle);
}

let toastTimer = null;

function showToast(message) {
  const toast = document.getElementById("toast");
  toast.textContent = message;
  toast.classList.add("show");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => toast.classList.remove("show"), 5000);
}

async function showSystemNotification(title, body) {
  if (!("Notification" in window)) {
    return false;
  }
  let permission = Notification.permission;
  if (permission !== "granted") {
    permission = await Notification.requestPermission();
  }
  if (permission !== "granted") {
    return false;
  }
  new Notification(title, {
    body,
    silent: false,
  });
  return true;
}

window.showSystemNotification = showSystemNotification;

function apiReady(callback) {
  if (window.pywebview && window.pywebview.api) {
    callback();
  } else {
    window.addEventListener("pywebviewready", () => callback());
  }
}

function renderRuntimeStatus() {
  const box = document.getElementById("runtime-status");
  const label = document.getElementById("runtime-status-label");
  const detail = document.getElementById("runtime-status-detail");
  if (!box || !label || !detail) return;
  const status = state.runtimeStatus || {
    level: "idle",
    label: "网络状态：空闲",
    detail: "当前没有进行中的录制",
  };
  box.classList.remove("idle", "ok", "active", "warn", "error");
  box.classList.add(status.level || "idle");
  label.textContent = `网络状态：${status.label || "-"}`;
  detail.textContent = status.detail || "";
}

async function loadRuntimeStatus() {
  const status = await window.pywebview.api.get_runtime_status();
  state.runtimeStatus = status || null;
  renderRuntimeStatus();
}

async function loadRooms(render = currentPage === "rooms") {
  const rooms = await window.pywebview.api.get_rooms();
  state.rooms = rooms;
  await loadRuntimeStatus();
  if (render) {
    renderRooms();
  }
  if (render || currentPage === "recordings") {
    renderRoomFilter();
  }
}

async function loadRecordings() {
  const roomFilter = document.getElementById("room-filter").value || "全部";
  const recordings = await window.pywebview.api.get_recordings(roomFilter);
  state.recordings = recordings;
  renderRecordings();
}

async function loadRelayStatus(preserveInputs = false, render = currentPage === "relay") {
  const relayStatus = await window.pywebview.api.get_relay_status();
  state.relayStatus = relayStatus || null;
  if (!relayStatus) return;
  const relayEnable = document.getElementById("relay-enable");
  if (relayEnable && (!preserveInputs || !state.relayDirty)) {
    relayEnable.checked = Boolean(relayStatus.enable);
  }
  const overlayEnable = document.getElementById("overlay-enable");
  if (overlayEnable && (!preserveInputs || !state.overlayDirty)) {
    overlayEnable.checked = Boolean(relayStatus.overlay_enabled);
  }
  updateRelayUrlPreview();
  if (render) {
    renderRelayTargets();
  }
}

function renderRelayTargets() {
  const container = document.getElementById("relay-target-list");
  if (!container) return;
  const targets = state.relayStatus?.targets || [];
  container.innerHTML = "";
  if (!targets.length) {
    const empty = document.createElement("div");
    empty.className = "relay-target-empty";
    empty.textContent = t("relay.targets.empty");
    container.appendChild(empty);
    return;
  }
  targets.forEach((target) => {
    const item = document.createElement("div");
    const durationText = target.recording_started_at
      ? formatDuration(Math.max(0, Date.now() / 1000 - target.recording_started_at))
      : "-";
    const statusKey = target.relay_active ? "relay.target.active" : "relay.target.idle";
    const badgeClass = target.relay_active ? "active" : "idle";
    const videoValue = target.relay_active ? target.relay_url : state.relayStatus?.relay_url || "-";
    const overlayValue = target.record_danmu && target.overlay_url
      ? target.overlay_url
      : t("relay.url.disabled");
    const safeName = escapeHtml(target.name);
    const safeId = escapeHtml(target.id);
    const safeDuration = escapeHtml(durationText);
    const safeVideoValue = renderRelayUrlEntries(target.relay_urls || state.relayStatus?.relay_urls, videoValue);
    const safeOverlayValue = target.record_danmu && target.overlay_url
      ? renderRelayUrlEntries(state.relayStatus?.overlay_urls, overlayValue)
      : escapeHtml(overlayValue);
    item.className = "relay-target-item";
    item.innerHTML = `
      <div class="relay-target-head">
        <div>
          <div class="relay-target-title">${safeName}</div>
          <div class="relay-target-subtitle">Web_Rid: ${safeId}</div>
        </div>
        <div class="relay-target-badge ${badgeClass}">${t(statusKey)}</div>
      </div>
      <div class="relay-target-meta">
        <div class="relay-target-subtitle">${t("relay.target.duration")}: ${safeDuration}</div>
      </div>
      <div class="relay-target-links">
        <div class="relay-target-link">
          <div class="relay-target-link-label">${t("relay.target.video")}</div>
          <div class="relay-target-link-value">${safeVideoValue}</div>
        </div>
        <div class="relay-target-link">
          <div class="relay-target-link-label">${t("relay.target.overlay")}</div>
          <div class="relay-target-link-value">${safeOverlayValue}</div>
        </div>
      </div>
    `;
    container.appendChild(item);
  });
}

function sourceLabel(source) {
  if (!source) return "-";
  const parts = [];
  if (source.title) parts.push(source.title);
  if (source.live_id) parts.push(`LiveId: ${source.live_id}`);
  if (source.host) parts.push(source.host);
  return parts.join(" / ") || "-";
}

async function loadWechatRelayStatus(preserveInputs = false, render = currentPage === "relay") {
  const status = await window.pywebview.api.get_wechat_relay_status();
  state.wechatRelayStatus = status || null;
  if (!status) return;
  const enable = document.getElementById("wechat-relay-enable");
  if (enable && (!preserveInputs || !state.wechatRelayDirty)) {
    enable.checked = Boolean(status.enable);
  }
  updateWechatRelayPreview();
  if (render) {
    renderWechatRelayTarget();
  }
}

function updateWechatRelayPreview() {
  const urlEl = document.getElementById("wechat-relay-url");
  const sourceEl = document.getElementById("wechat-current-source");
  if (!state.wechatRelayStatus) return;
  if (urlEl) {
    urlEl.textContent = state.wechatRelayStatus.relay_url || "http://127.0.0.1:8092/live.flv";
  }
  if (sourceEl) {
    sourceEl.textContent = sourceLabel(state.wechatRelayStatus.current);
  }
}

function renderWechatRelayTarget() {
  const container = document.getElementById("wechat-relay-target");
  if (!container) return;
  const status = state.wechatRelayStatus || {};
  container.innerHTML = "";
  const item = document.createElement("div");
  const running = Boolean(status.running);
  const badgeClass = running ? "active" : "idle";
  const badgeText = running ? "转播中" : "未转播";
  const activeSource = status.source || status.current;
  const sourceText = sourceLabel(activeSource);
  const currentText = sourceLabel(status.current);
  const relayUrl = status.relay_url || "-";
  const error = status.error || "";
  item.className = "relay-target-item";
  item.innerHTML = `
    <div class="relay-target-head">
      <div>
        <div class="relay-target-title">视频号直播</div>
        <div class="relay-target-subtitle">${escapeHtml(currentText)}</div>
      </div>
      <div class="relay-target-badge ${badgeClass}">${escapeHtml(badgeText)}</div>
    </div>
    <div class="relay-target-links">
      <div class="relay-target-link">
        <div class="relay-target-link-label">OBS 地址</div>
        <div class="relay-target-link-value">${escapeHtml(relayUrl)}</div>
      </div>
      <div class="relay-target-link">
        <div class="relay-target-link-label">当前转播源</div>
        <div class="relay-target-link-value">${escapeHtml(sourceText)}</div>
      </div>
      ${error ? `
      <div class="relay-target-link">
        <div class="relay-target-link-label">状态提示</div>
        <div class="relay-target-link-value">${escapeHtml(error)}</div>
      </div>` : ""}
    </div>
  `;
  container.appendChild(item);
}

function switchRelayTab(tab) {
  const next = tab === "wechat" ? "wechat" : "recording";
  state.activeRelayTab = next;
  document.querySelectorAll(".relay-tab").forEach((btn) => {
    btn.classList.toggle("active", btn.dataset.relayTab === next);
  });
  document.querySelectorAll(".relay-tab-panel").forEach((panel) => {
    panel.classList.add("hidden");
  });
  const target = document.getElementById(`relay-tab-${next}`);
  if (target) target.classList.remove("hidden");
  if (next === "wechat") {
    loadWechatRelayStatus(true, true);
  } else {
    loadRelayStatus(true, true);
  }
}

function renderRooms() {
  const container = document.getElementById("room-rows");
  container.innerHTML = "";
  state.rooms.forEach((room) => {
    const yesText = t("common.yes");
    const noText = t("common.no");
    const stateLabel = translateRoomState(room.state);
    const stateClass = getRoomStateClass(room.state);
    let durationText = "-";
    if (room.recording_started_at) {
      const now = Date.now() / 1000;
      durationText = formatDuration(Math.max(0, now - room.recording_started_at));
    } else if (typeof room.recording_seconds === "number") {
      durationText = formatDuration(room.recording_seconds);
    }
    const row = document.createElement("div");
    row.className = "room-row room-item";
    row.innerHTML = `
      <div>${escapeHtml(room.name)}</div>
      <div>${renderPlatformBadge(room.platform)}</div>
      <div class="room-id">${escapeHtml(room.display_id || room.id)}</div>
      <div class="state-label state-${stateClass}">
        <span class="state-dot"></span>
        <span>${escapeHtml(stateLabel)}</span>
      </div>
      <div><button class="pill ${room.auto_record ? "on" : "off"}" data-action="auto">${room.auto_record ? yesText : noText}</button></div>
      <div><button class="pill ${room.important ? "on" : "off"}" data-action="important">${room.important ? yesText : noText}</button></div>
      <div class="room-duration" data-start="${escapeHtml(room.recording_started_at ?? "")}">${escapeHtml(durationText)}</div>
      <div class="room-actions">
        ${room.platform === "douyin" ? `<button class="icon-btn" data-action="danmu" aria-pressed="${!!room.record_danmu}" title="${t("rooms.danmu")}: ${room.record_danmu ? yesText : noText}"><i class="mdi ${room.record_danmu ? "mdi-message-text" : "mdi-message-off-outline"}"></i></button>` : ""}
        <button class="icon-btn" data-action="open"><i class="mdi mdi-folder-outline"></i></button>
        <button class="icon-btn" data-action="remove"><i class="mdi mdi-trash-can-outline"></i></button>
      </div>
    `;
    row.querySelectorAll("button").forEach((btn) => {
      btn.addEventListener("click", async () => {
        const action = btn.dataset.action;
        if (action === "auto") {
          await window.pywebview.api.toggle_auto_record(room.id);
        } else if (action === "important") {
          await window.pywebview.api.toggle_important(room.id);
        } else if (action === "danmu") {
          await window.pywebview.api.toggle_record_danmu(room.id);
        } else if (action === "open") {
          await window.pywebview.api.open_folder(room.name);
        } else if (action === "remove") {
          await window.pywebview.api.remove_room(room.id);
        }
        await loadRooms();
      });
    });
    container.appendChild(row);
  });
  updateRoomDurations();
}

function renderRoomFilter() {
  const select = document.getElementById("room-filter");
  const current = select.value || "全部";
  select.innerHTML = "";
  const all = document.createElement("option");
  all.value = "全部";
  all.textContent = t("common.all");
  select.appendChild(all);
  state.rooms.forEach((room) => {
    const option = document.createElement("option");
    option.value = room.name;
    option.textContent = room.name;
    select.appendChild(option);
  });
  select.value = current;
}

function renderRecordings() {
  const list = document.getElementById("file-list");
  list.innerHTML = "";
  state.recordings.forEach((file) => {
    const item = document.createElement("div");
    item.className = "file-item";
    if (state.selectedFile && state.selectedFile.path === file.path) {
      item.classList.add("active");
    }
    item.innerHTML = `
      <div class="file-info">
        <div>${escapeHtml(file.name)}</div>
        <div class="file-hint">${escapeHtml(file.room)}</div>
      </div>
      <div class="file-actions">
        <button class="icon-btn" data-action="delete" title="delete">
          <i class="mdi mdi-trash-can-outline"></i>
        </button>
        <i class="mdi mdi-chevron-right"></i>
      </div>
    `;
    item.addEventListener("click", () => {
      state.selectedFile = file;
      updateFilePanel();
      renderRecordings();
    });
    const deleteBtn = item.querySelector("[data-action='delete']");
    deleteBtn.addEventListener("click", async (event) => {
      event.stopPropagation();
      await deleteRecording(file);
    });
    list.appendChild(item);
  });
  updateFilePanel();
}

function syncRenderButton() {
  const renderBtn = document.getElementById("render-btn");
  if (!renderBtn) return;
  const canRender = !!(state.selectedFile && state.selectedFile.has_xml);
  const busy = !!state.taskId;
  renderBtn.disabled = busy || !canRender;
  document.getElementById("engine-select").disabled = busy;
  document.getElementById("style-select").disabled = busy;
  if (busy) {
    renderBtn.innerHTML = `<i class="mdi mdi-progress-clock"></i> ${t("render.processing")}`;
    return;
  }
  renderBtn.innerHTML = `<i class="mdi mdi-movie-open-outline"></i><span data-i18n="recordings.render">${t("recordings.render")}</span>`;
}

function updateFilePanel() {
  const fileTitle = document.getElementById("file-title");
  const fileHint = document.getElementById("file-hint");
  const xmlStatus = document.getElementById("xml-status");
  const assStatus = document.getElementById("ass-status");
  const mp4Status = document.getElementById("mp4-status");

  if (!state.selectedFile) {
    fileTitle.textContent = t("recordings.emptyTitle");
    fileHint.textContent = t("recordings.emptyHint");
    xmlStatus.textContent = `${t("recordings.status.xml")}: -`;
    assStatus.textContent = `${t("recordings.status.ass")}: -`;
    mp4Status.textContent = `${t("recordings.status.mp4")}: -`;
    syncRenderButton();
    if (!state.taskId) {
      updateProgress(null);
    }
    return;
  }

  const file = state.selectedFile;
  const hasText = t("common.has");
  const noneText = t("common.none");
  fileTitle.textContent = file.name;
  fileHint.textContent = file.room;
  xmlStatus.textContent = `${t("recordings.status.xml")}: ${file.has_xml ? hasText : noneText}`;
  assStatus.textContent = `${t("recordings.status.ass")}: ${file.has_ass ? hasText : noneText}`;
  mp4Status.textContent = `${t("recordings.status.mp4")}: ${file.has_danmu_mp4 ? hasText : noneText}`;
  syncRenderButton();
  if (!state.taskId) {
    updateProgress(null);
  }
}

function updateStylePreview() {
  const mode = document.getElementById("style-select").value;
  const engine = document.getElementById("engine-select");
  for (const option of engine.options) {
    option.disabled = (mode === "chat_fx" && !["auto", "native"].includes(option.value)) ||
      (option.value === "native" && mode === "marquee") ||
      (option.value === "benchmark" && mode !== "chat_plain");
  }
  if (engine.selectedOptions[0]?.disabled) engine.value = "auto";
  const chat = document.getElementById("preview-chat");
  const marquee = document.getElementById("preview-marquee");
  if (mode === "marquee") {
    chat.classList.add("hidden");
    marquee.classList.remove("hidden");
  } else {
    chat.classList.remove("hidden");
    marquee.classList.add("hidden");
  }
}

async function renderDanmu() {
  if (!state.selectedFile || state.taskId) return;
  const mode = document.getElementById("style-select").value;
  syncRenderButton();
  try {
    const engine = document.getElementById("engine-select");
    const result = await window.pywebview.api.render_danmu(state.selectedFile.path, mode, engine.value);
    if (engine.value === "benchmark" && result?.ok) engine.value = "auto";
    if (result && result.ok && result.task_id) {
      state.taskId = result.task_id;
      showToast(t("toast.task.started"));
      syncRenderButton();
      updateProgress(null, null, true);
      pollTask();
      return;
    }
    showRenderError(result);
  } catch (err) {
    showToast(t("toast.call.fail"));
  } finally {
    syncRenderButton();
  }
}

function summarizeRenderError(details) {
  const lines = String(details).split(/\r?\n/).map(line => line.trim()).filter(Boolean);
  const specific = lines.find(line => /unrecognized option|no such filter|cannot load|no capable devices|unknown encoder/i.test(line));
  const general = lines.find(line => /error|failed|timeout|cancelled|incomplete/i.test(line) && !/^(configuration:|ffmpeg version|built with)/i.test(line));
  return (specific || general || lines[0] || t("error.unknown")).slice(0, 500);
}

function showRenderError(result) {
  const details = String(renderError(result));
  const dialog = document.getElementById("render-error-dialog");
  document.getElementById("render-error-summary").textContent = summarizeRenderError(details);
  document.getElementById("render-error-details").value = details;
  const copy = document.getElementById("render-error-copy");
  copy.textContent = "複製完整錯誤";
  copy.onclick = async () => {
    try {
      await navigator.clipboard.writeText(details);
      copy.textContent = "已複製";
    } catch (_) {
      const field = document.getElementById("render-error-details");
      field.focus();
      field.select();
      copy.textContent = "請按 Ctrl+C 複製";
    }
  };
  document.getElementById("render-error-close").onclick = () => dialog.close();
  if (!dialog.open) dialog.showModal();
}

function renderError(result) {
  const errorMap = {
    "no xml": t("error.no_xml"),
    "exists": t("error.exists"),
    "ffmpeg failed": t("error.ffmpeg_failed"),
    "ffmpeg not found": t("error.ffmpeg_not_found"),
    "ass failed": t("error.ass_failed"),
    "burn failed": t("error.burn_failed"),
  };
  return errorMap[result?.error] || result?.error || t("error.unknown");
}

function pollTask() {
  if (!state.taskId) return;
  if (state.taskTimer) {
    clearInterval(state.taskTimer);
  }
  state.taskTimer = setInterval(async () => {
    const status = await window.pywebview.api.get_task(state.taskId);
    if (!status || status.status === "unknown") {
      showToast(t("toast.task.unknown"));
      clearInterval(state.taskTimer);
      state.taskTimer = null;
      state.taskId = null;
      syncRenderButton();
      updateProgress(null);
      return;
    }
    if (status.status === "done") {
      clearInterval(state.taskTimer);
      state.taskTimer = null;
      state.taskId = null;
      syncRenderButton();
      updateProgress(null);
      if (status.ok) {
        showToast([t("toast.render.success"), status.engine, Number.isFinite(status.elapsed) ? `${status.elapsed.toFixed(1)}s` : null].filter(Boolean).join(" · "));
        await loadRecordings();
      } else {
        showRenderError(status);
      }
      return;
    }
    if (typeof status.progress === "number") {
      updateProgress(status.progress, status.phase);
    } else {
      updateProgress(null, status.phase, true);
    }
  }, 250);
}

function updateProgress(percent, phase, indeterminate = false) {
  const text = document.getElementById("progress-text");
  const fill = document.getElementById("progress-fill");
  const track = fill ? fill.parentElement : null;
  if (percent == null) {
    if (text) {
      text.textContent = indeterminate ? t("progress.loading") : t("progress.idle");
    }
    if (fill) {
      fill.style.width = indeterminate ? "" : "0%";
    }
    if (track) {
      track.classList.toggle("indeterminate", indeterminate);
    }
    return;
  }
  if (track) {
    track.classList.remove("indeterminate");
  }
  const rounded = Math.round(percent * 10) / 10;
  const base = t("progress.label");
  const template = phase ? base : base.replace(/\s*[·•\-–—]*\s*\{phase\}/, "");
  text.textContent = format(template, { percent: rounded, phase: phase || "" });
  fill.style.width = `${rounded}%`;
}

function updateRoomDurations() {
  const now = Date.now() / 1000;
  document.querySelectorAll(".room-duration").forEach((el) => {
    const start = parseInt(el.dataset.start || "", 10);
    if (!start) {
      el.textContent = "-";
      return;
    }
    el.textContent = formatDuration(Math.max(0, now - start));
  });
}

function startDurationTimer() {
  if (durationTimer) return;
  durationTimer = setInterval(updateRoomDurations, 1000);
}

function startRoomPolling() {
  if (roomsTimer) return;
  roomsTimer = setInterval(async () => {
    if (currentPage === "rooms") {
      await loadRooms(true);
      return;
    }
    if (currentPage === "relay") {
      if (state.activeRelayTab === "wechat") {
        await loadWechatRelayStatus(true, true);
      } else {
        await loadRelayStatus(true, true);
      }
      return;
    }
    if (currentPage === "recordings") {
      await loadRecordings();
    }
  }, 4000);
}
function bindEvents() {
  document.getElementById("add-room").addEventListener("click", openAddRoomModal);

  document.getElementById("refresh-files").addEventListener("click", loadRecordings);
  document.getElementById("room-filter").addEventListener("change", loadRecordings);
  document.getElementById("render-btn").addEventListener("click", renderDanmu);
  document.getElementById("test-notification").addEventListener("click", testSystemNotification);
  document.getElementById("style-select").addEventListener("change", updateStylePreview);
  document.getElementById("setting-language").addEventListener("change", (event) => {
    applyLanguage(event.target.value);
    renderRoomFilter();
    if (currentPage === "rooms") {
      renderRooms();
    } else if (currentPage === "relay") {
      renderRelayTargets();
      renderWechatRelayTarget();
    } else if (currentPage === "recordings") {
      renderRecordings();
    }
    updateRelayUrlPreview();
    updateRelayAddressModalText();
    updateFilePanel();
    updateProgress(null);
  });
  document
    .getElementById("open-recordings-folder")
    .addEventListener("click", async () => {
      if (state.selectedFile && state.selectedFile.room) {
        await window.pywebview.api.open_folder(state.selectedFile.room);
      } else {
        await window.pywebview.api.open_download_folder();
      }
    });

  document.getElementById("save-settings").addEventListener("click", saveSettings);
  document.getElementById("save-relay").addEventListener("click", saveRelaySettings);
  document.getElementById("edit-relay-url").addEventListener("click", () => openRelayAddressModal("relay"));
  document.getElementById("edit-overlay-url").addEventListener("click", () => openRelayAddressModal("overlay"));
  document.getElementById("save-wechat-relay")?.addEventListener("click", saveWechatRelaySettings);
  document.getElementById("refresh-wechat-relay")?.addEventListener("click", refreshWechatRelay);
  document.getElementById("edit-wechat-relay-url")?.addEventListener("click", () => openRelayAddressModal("wechat"));
  document.getElementById("choose-download-dir").addEventListener("click", chooseDownloadDir);
  document.getElementById("open-download-dir").addEventListener("click", async () => {
    await window.pywebview.api.open_download_folder();
  });

  const relayEnable = document.getElementById("relay-enable");
  relayEnable?.addEventListener("change", () => {
    state.relayDirty = true;
  });
  const overlayEnable = document.getElementById("overlay-enable");
  overlayEnable?.addEventListener("change", () => {
    state.overlayDirty = true;
  });
  const wechatRelayEnable = document.getElementById("wechat-relay-enable");
  wechatRelayEnable?.addEventListener("change", () => {
    state.wechatRelayDirty = true;
  });
  document.querySelectorAll(".relay-tab[data-relay-tab]").forEach((btn) => {
    btn.addEventListener("click", () => switchRelayTab(btn.dataset.relayTab));
  });
}

function bindNavigation() {
  const navItems = document.querySelectorAll(".nav-item[data-page]");

  navItems.forEach((item) => {
    item.addEventListener("click", () => {
      const page = item.dataset.page;
      if (!page || !pageMeta[page]) return;
      document.querySelectorAll(".nav-item[data-page]").forEach((btn) => btn.classList.remove("active"));
      item.classList.add("active");
      document.querySelectorAll(".page").forEach((section) => section.classList.add("hidden"));
      const target = document.getElementById(`page-${page}`);
      if (target) {
        target.classList.remove("hidden");
      }
      currentPage = page;
      updatePageHeader();
      if (page === "rooms") {
        loadRooms(true);
      } else if (page === "relay") {
        loadRelayStatus(true, true);
        loadWechatRelayStatus(true, true);
      } else if (page === "recordings") {
        loadRecordings();
        renderRoomFilter();
      }
    });
  });
  updatePageHeader();
}

async function loadSettings() {
  const settings = await window.pywebview.api.get_settings();
  if (!settings) return;
  const language = document.getElementById("setting-language");
  const downloadDir = document.getElementById("setting-download-dir");
  if (settings.language) {
    language.value = settings.language;
  }
  if (settings.download_dir) {
    downloadDir.value = settings.download_dir;
  }
  applyLanguage(language.value || "zh-Hans");
  renderRoomFilter();
  if (currentPage === "rooms") {
    renderRooms();
  }
  updateFilePanel();
  updateProgress(null);
}

async function deleteRecording(file) {
  const message = format(t("recordings.delete.confirm"), { name: file.name });
  if (!window.confirm(message)) {
    return;
  }
  const result = await window.pywebview.api.delete_recording(file.path);
  if (result && result.ok) {
    if (state.selectedFile && state.selectedFile.path === file.path) {
      state.selectedFile = null;
    }
    showToast(t("toast.delete.success"));
    await loadRecordings();
  } else {
    showToast(result?.error || t("toast.delete.fail"));
  }
}

async function saveSettings() {
  const language = document.getElementById("setting-language").value;
  const downloadDir = document.getElementById("setting-download-dir").value.trim();
  const result = await window.pywebview.api.set_settings(
    language,
    downloadDir
  );
  if (result && result.ok) {
    applyLanguage(language);
    renderRoomFilter();
    if (currentPage === "rooms") {
      renderRooms();
    }
    updateFilePanel();
    updateProgress(null);
    showToast(t("toast.settings.saved"));
  } else {
    showToast(result?.error || t("toast.settings.failed"));
  }
}

async function testSystemNotification() {
  try {
    const result = await window.pywebview.api.test_system_notification();
    if (result && result.ok) {
      showToast(t("toast.notification.sent"));
    } else {
      showToast(result?.error || t("toast.notification.failed"));
    }
  } catch (err) {
    showToast(t("toast.notification.failed"));
  }
}

async function saveRelaySettings() {
  const relayEnable = document.getElementById("relay-enable").checked;
  const overlayEnable = document.getElementById("overlay-enable").checked;
  const relayBind = (state.relayStatus?.bind || "0.0.0.0").trim() || "0.0.0.0";
  let relayPort = Number(state.relayStatus?.port) || 8090;
  if (!Number.isFinite(relayPort) || relayPort <= 0 || relayPort > 65535) {
    relayPort = 8090;
  }
  const result = await window.pywebview.api.set_relay_settings(
    relayEnable,
    relayBind,
    relayPort,
    overlayEnable
  );
  if (result && result.ok) {
    state.relayDirty = false;
    state.overlayDirty = false;
    state.relayStatus = result;
    updateRelayUrlPreview();
    renderRelayTargets();
    showToast(t("toast.relay.saved"));
  } else {
    showToast(result?.error || t("toast.relay.failed"));
  }
}

async function saveWechatRelaySettings() {
  const enable = document.getElementById("wechat-relay-enable").checked;
  const bind = (state.wechatRelayStatus?.bind || "127.0.0.1").trim() || "127.0.0.1";
  let port = Number(state.wechatRelayStatus?.port) || 8092;
  if (!Number.isFinite(port) || port <= 0 || port > 65535) {
    port = 8092;
  }
  const result = await window.pywebview.api.set_wechat_relay_settings(enable, bind, port);
  if (result && result.ok) {
    state.wechatRelayDirty = false;
    state.wechatRelayStatus = result;
    updateWechatRelayPreview();
    renderWechatRelayTarget();
    showToast("视频号转播设置已保存");
  } else {
    showToast(result?.error || "视频号转播设置保存失败");
  }
}

async function refreshWechatRelay() {
  const result = await window.pywebview.api.refresh_wechat_relay();
  if (result && result.ok) {
    state.wechatRelayStatus = result;
    updateWechatRelayPreview();
    renderWechatRelayTarget();
    showToast("视频号直播源已刷新");
  } else {
    showToast(result?.error || "视频号直播源刷新失败");
  }
}

function updateRelayAddressModalText() {
  const title = document.getElementById("relay-address-modal-title");
  const subtitle = document.getElementById("relay-address-modal-subtitle");
  if (title) {
    title.textContent = relayAddressModalType === "wechat"
      ? "修改视频号转播地址"
      : relayAddressModalType === "overlay"
        ? t("relay.modal.title.overlay")
        : t("relay.modal.title.relay");
  }
  if (subtitle) {
    subtitle.textContent = t("relay.modal.subtitle");
  }
}

function openRelayAddressModal(type) {
  relayAddressModalType = type === "overlay" ? "overlay" : type === "wechat" ? "wechat" : "relay";
  const bindInput = document.getElementById("relay-address-bind");
  const portInput = document.getElementById("relay-address-port");
  if (relayAddressModalType === "overlay") {
    bindInput.value = state.relayStatus?.overlay_bind || "127.0.0.1";
    portInput.value = state.relayStatus?.overlay_port || 8091;
  } else if (relayAddressModalType === "wechat") {
    bindInput.value = state.wechatRelayStatus?.bind || "127.0.0.1";
    portInput.value = state.wechatRelayStatus?.port || 8092;
  } else {
    bindInput.value = state.relayStatus?.bind || "0.0.0.0";
    portInput.value = state.relayStatus?.port || 8090;
  }
  updateRelayAddressModalText();
  document.getElementById("relay-address-modal").classList.remove("hidden");
  bindInput.focus();
  bindInput.select();
}

function closeRelayAddressModal() {
  document.getElementById("relay-address-modal").classList.add("hidden");
}

async function saveRelayAddressModal() {
  const bindInput = document.getElementById("relay-address-bind");
  const portInput = document.getElementById("relay-address-port");
  const bind = bindInput.value.trim() || (relayAddressModalType === "relay" ? "0.0.0.0" : "127.0.0.1");
  let port = parseInt(portInput.value.trim(), 10);
  const fallbackPort = relayAddressModalType === "overlay" ? 8091 : relayAddressModalType === "wechat" ? 8092 : 8090;
  if (Number.isNaN(port) || port <= 0 || port > 65535) {
    port = fallbackPort;
  }

  let result;
  if (relayAddressModalType === "overlay") {
    result = await window.pywebview.api.set_overlay_settings(
      bind,
      port,
      document.getElementById("overlay-enable").checked
    );
  } else if (relayAddressModalType === "wechat") {
    result = await window.pywebview.api.set_wechat_relay_settings(
      document.getElementById("wechat-relay-enable").checked,
      bind,
      port
    );
  } else {
    result = await window.pywebview.api.set_relay_settings(
      document.getElementById("relay-enable").checked,
      bind,
      port
    );
  }

  if (result && result.ok) {
    if (relayAddressModalType === "overlay") {
      state.overlayDirty = false;
    } else if (relayAddressModalType === "wechat") {
      state.wechatRelayDirty = false;
      state.wechatRelayStatus = result;
      closeRelayAddressModal();
      updateWechatRelayPreview();
      renderWechatRelayTarget();
      showToast("视频号转播设置已保存");
      return;
    } else {
      state.relayDirty = false;
    }
    state.relayStatus = result;
    closeRelayAddressModal();
    updateRelayUrlPreview();
    renderRelayTargets();
    showToast(t("toast.relay.saved"));
  } else {
    showToast(result?.error || t("toast.relay.failed"));
  }
}

async function chooseDownloadDir() {
  const result = await window.pywebview.api.choose_download_dir();
  if (result && result.ok && result.path) {
    document.getElementById("setting-download-dir").value = result.path;
  } else if (result && result.error && result.error !== "cancel") {
    showToast(result.error);
  }
}

apiReady(async () => {
  bindEvents();
  bindNavigation();
  bindAddRoomModal();
  bindRelayAddressModal();
  updateStylePreview();
  await loadRooms();
  await loadRecordings();
  await loadSettings();
  await loadRelayStatus();
  await loadWechatRelayStatus();
  startDurationTimer();
  startRoomPolling();
});

function openAddRoomModal() {
  const modal = document.getElementById("add-room-modal");
  modal.classList.remove("hidden");
  document.getElementById("add-room-name").value = "";
  document.getElementById("add-room-platform").value = "douyin";
  document.getElementById("add-room-id").value = "";
  document.getElementById("add-room-auto").checked = true;
  document.getElementById("add-room-danmu").disabled = false;
  document.getElementById("add-room-danmu").checked = true;
  document.getElementById("add-room-important").checked = false;
}

function closeAddRoomModal() {
  document.getElementById("add-room-modal").classList.add("hidden");
}

async function submitAddRoom() {
  const name = document.getElementById("add-room-name").value.trim();
  const platform = document.getElementById("add-room-platform").value;
  const roomInput = document.getElementById("add-room-id").value.trim();
  const autoRecord = document.getElementById("add-room-auto").checked;
  const important = document.getElementById("add-room-important").checked;

  if (!roomInput) {
    showToast(t("toast.add.missing"));
    return;
  }
  const result = await window.pywebview.api.add_room_manual(
    name,
    roomInput,
    autoRecord,
    platform === "douyin" && document.getElementById("add-room-danmu").checked,
    important,
    platform
  );
  if (result && result.ok) {
    showToast(t("toast.added"));
    closeAddRoomModal();
    await loadRooms();
    await loadRecordings();
    return;
  }
  showToast(localizeAddRoomError(result?.error));
}

function bindAddRoomModal() {
  document.getElementById("add-room-platform").addEventListener("change", (event) => {
    document.getElementById("add-room-danmu").disabled = event.target.value !== "douyin";
  });
  document.getElementById("close-add-room").addEventListener("click", closeAddRoomModal);
  document.getElementById("cancel-add-room").addEventListener("click", closeAddRoomModal);
  document.getElementById("confirm-add-room").addEventListener("click", submitAddRoom);
  document.querySelectorAll("[data-close='add-room']").forEach((node) => {
    node.addEventListener("click", closeAddRoomModal);
  });
}

function bindRelayAddressModal() {
  document.getElementById("close-relay-address").addEventListener("click", closeRelayAddressModal);
  document.getElementById("cancel-relay-address").addEventListener("click", closeRelayAddressModal);
  document.getElementById("confirm-relay-address").addEventListener("click", saveRelayAddressModal);
  document.querySelectorAll("[data-close='relay-address']").forEach((node) => {
    node.addEventListener("click", closeRelayAddressModal);
  });
}
