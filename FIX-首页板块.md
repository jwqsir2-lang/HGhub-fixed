# 功能说明：v1.2.6 首页新增「首页板块」（黄果原创 / 最近上新 / 精选推荐）

## 背景

站点首页（huangguoai.com）有三个内容板块：黄果原创、最近上新、精选推荐，
app 首页此前只有沉浸式推荐流，没有这三个板块。本版补齐：首页左上角加
「首页板块」入口，进入板块总览页（每板块一排横向卡片），点「全部」进
分页网格页，点卡片进播放流（与分类/搜索同一套 push feed 机制）。

## 数据源（2026-11-26 服务端实测）

站点有现成的首页板块接口（此前 app 未用）：

```
GET /api/home/latest?page={p}&size={s}      → 最近上新（发布时间倒序）
GET /api/home/recommends?page={p}&size={s}  → 精选推荐（站方推荐序）
```

两者回包都是 `{data:{items,total,page,size},status:1}`——注意与
`/api/videos` 的 `{items,pagination}` 形状不同，Rust 侧
`normalize_home_page` 归一化为应用统一的 `{items,pagination}` 后再给前端。

**黄果原创没有独立接口**（`/api/home/original`、`/api/videos/original`、
`/api/videos?badge=…` 均实测不存在/无效；站方该板块与 `/original/` 列表页
都是服务端渲染）。原创作品在各列表接口里带 `badge="黄果原创"` 角标字段
（`/api/videos` 的 `is_original` 在首页接口里不下发，只有 badge），故：

- 板块总览：扫 `/api/home/latest` 前 3 页（每页 20 条）按 badge 过滤取 10 条；
- 板块全部页：逐页扫上新列表过滤角标，直到扫完上新列表为止。

两者都是「最新在前」，与站点首页该板块的取向一致；与站方 `/original/`
页的站内排序（偏热度/编辑序）不完全相同，这是无官方接口时的取舍。

## 改动

- `src-tauri/src/api.rs`：新增 `api_home_latest` / `api_home_recommends`
  命令与 `normalize_home_page`；`src-tauri/src/lib.rs` 注册。
- `src/api.ts`：新增 `api.homeLatest` / `api.homeRecommends`；
  `src/types.ts` 的 `VideoCard` 补 `badge?: string`。
- `src/pages/Sections.tsx`（新）：`SectionsPage` 板块总览 +
  `SectionPage` 分页网格（按板块切换数据源，原创走角标过滤游标）。
- `src/store.tsx`：`Page`/`PageInput` 新增 `sections` / `section` 两种页面；
  `src/App.tsx` 的 `StackPage` 接线。
- `src/pages/Home.tsx`：推荐流左上角加「首页板块」入口按钮（仅在流已加载时显示）。
- 版本号 1.2.5 → 1.2.6（package.json、src-tauri/tauri.conf.json）。

## 验证

- 接口均为 2026-11-26 当晚以站点现行域名直连实测（回包结构、分页、
  badge 取值逐项核对），不是按文档猜测。
- 前端 `tsc --noEmit` 通过；Release 构建与真机手感由站长确认。

## v1.2.7 入口改版（2026-11-27）

站长反馈：v1.2.6 的首页悬浮按钮位置不行。改版：

- 删除推荐流左上角的「首页板块」悬浮按钮与板块总览页（SectionsPage 一并移除）；
- 三个板块改为桌面左侧栏的正式菜单项，插在「分类」与「我的」之间：
  首页 / 分类 / **黄果原创 / 最近上新 / 精选推荐** / 我的 / 排行榜 / 设置；
- 点击菜单项直接打开对应板块页（SectionPage 不变），高亮逻辑与
  排行榜/设置同套（栈顶为该板块页时亮起、在该页时重复点击不叠页）。
- 图标：黄果原创=场记板（IClapper）、最近上新=时钟（IClock）、精选推荐=星标（IStar）。

## v1.2.8 修复（2026-11-27，站长真机反馈）

1. **板块图片全灭**：`/api/home/latest|recommends` 的 cover 是相对路径
   （`/upload_01/...`），feed/分类接口返回的是图片 CDN 绝对地址；
   相对路径经前端本地协议（hg.localhost/img）取图必然失败。
   修复：Rust `normalize_home_page` 里把相对 cover 补成
   `https://pic.qnlycc.cn` + 路径（与其它接口同一 CDN，站点首页自身
   亦如此拼；该 CDN 无签名参数可访问，实测 200；源站域名直出该路径为 404）。
2. **尺寸中和**（站长：板块图偏大、分类图偏小）：
   - 板块页 Masonry 加 dense 变体：宽屏 3→4 列（xl 4→5 列），单图变小；
   - 分类总览横滑卡 RowCard 宽度 104→144px，单图变大。
   频道页/搜索页的 Masonry 不受影响。
3. 站长新规：Release 资产从此保留 APK，不再删除。

## v1.2.9 修复（2026-12-07，站长反馈三个菜单打不开）

站长截图：精选推荐页报 `error sending request for url
(https://huangguoai.com/api/home/recommends?page=1&size=20) ← client error
(Connect) ← tcp connect error`。同晚服务端实测：`/api/home/latest` 与
`/api/home/recommends` 本身仍在，但经常在响应中途断连（remote closed /
incomplete read），成功率明显低于普通列表；`/api/videos?sort=new` 为最新
倒序、`/api/videos?sort=hot` 为热度序，均可分页。

修复：板块接口失败时自动备用 `/api/videos` 排序列表——最近上新备用
`sort=new`、精选推荐备用 `sort=hot`；黄果原创继续扫最近上新并按角标
过滤，备用列表用 `is_original` 补回 `badge="黄果原创"`。主接口恢复时
仍优先用站方板块数据，备用只在主接口失败时接管，避免菜单整页打不开。

## v1.3.0 修复（2026-12-08，站长真机反馈封面全黑、点开暂无播放地址）

站长截图：最近上新列表能出 20 部但封面全黑；点开《时停手表》报
「暂无播放地址」。实测定位：

1. **封面 CDN 域名已换**：v1.2.8 补的 `pic.qnlycc.cn` 现在直接断连
   （remote closed）；`/api/videos` 返回的签名封面域名已是
   `pic.adjykj.com`，同路径不带签名也可取（200，AES 解密后为正常
   PNG/JPEG，抽查 5 张全对）。修复：`normalize_home_page` 的
   IMG_CDN 改为 `https://pic.adjykj.com`。
2. **播放地址被旧接口盖错**：`POST /api/videos/{id}/episodes/{ep}/playback`
   游客实测正常（《时停手表》id=7628 返回 streams.main）；但 app 带过期
   token 时该接口可回 401，且播放 POST 在网络层不自动重试，失败后又去
   问只回空 `video_url` 的旧 GET 接口，于是真实错误被盖成「暂无播放地址」。
   修复：依次试带 token → 不带 token → 带 token（失败时网络层翻转
   代理/直连模式，后一次自动换路）；三试皆败时回真实错误，不再问旧接口。
   吃瓜帖子播放同理加不带 token 兜底。

## v1.3.1 修复（2026-12-09，封面 CDN 第三次换域名）

今早实测：v1.3.0 刚换上的 `pic.adjykj.com` 已断连（空回复），
`/api/videos` 返回的签名封面域名已变为 `pic.gwvoos.com`，同路径
不带签名可取图（200，解密为正常 JPEG）；三个板块/列表接口本身正常。
板块封面写死域名已是第三次失效，故 v1.3.1 不只换域名：
`normalize_home_page` 主域名改 gwvoos，`media::load_image` 在原地址
失败时按同一路径依次换已知域名（gwvoos / adjykj / qnlycc）重试，
下次站点再轮换到已知域名时封面可自愈。
