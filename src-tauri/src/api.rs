//! 业务命令：登录 / 列表 / 详情 / 播放 / 互动。

use crate::net::{base, edge};
use crate::session::SessionStore;
use serde_json::{json, Value};
use tauri::State;
use tauri_plugin_opener::OpenerExt;

pub struct Api {
    pub session: SessionStore,
}

impl Api {
    pub fn new() -> Self {
        Self {
            session: SessionStore::new(),
        }
    }

    /// 当前线路连不上（DNS 解析失败 / 连接错误，如 2026-12-11 主域名
    /// huangguoai.com 在用户网络下 DNS 无记录）时，自动从地址发布页
    /// 抓镜像线路逐条重试同一请求；成功后把线路切过去并落盘，
    /// 后续请求直接走新线路。镜像只供游客：不带 token（固定线路除外）。
    async fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        with_token: bool,
    ) -> Result<Value, String> {
        let origin = base();
        let token = if with_token {
            self.session.token(&origin)
        } else {
            None
        };
        let first = edge(&origin, method, path, body.clone(), token.as_deref()).await;
        let err = match first {
            Ok(v) => return Ok(v),
            Err(e) => e,
        };
        let connect_dead = err.contains("dns error")
            || err.contains("client error (Connect")
            || err.contains("error sending request");
        if !connect_dead {
            return Err(err);
        }
        let Ok(mirrors) = crate::lines::mirrors().await else {
            return Err(err);
        };
        let mut tried = 0;
        if let Some(items) = mirrors.get("items").and_then(Value::as_array) {
            for item in items {
                if tried >= 6 {
                    break;
                }
                let Some(candidate) = item.get("url").and_then(Value::as_str) else {
                    continue;
                };
                let candidate = candidate.trim_end_matches('/');
                if candidate == origin {
                    continue;
                }
                tried += 1;
                let cand_token = if crate::net::trusted_auth_origin(candidate) {
                    token.as_deref()
                } else {
                    None
                };
                if let Ok(v) = edge(candidate, method, path, body.clone(), cand_token).await {
                    if let Ok(next) = crate::net::set_base(candidate) {
                        if next != origin {
                            self.session.clear();
                        }
                    }
                    return Ok(v);
                }
            }
        }
        Err(err)
    }

    async fn get(&self, path: &str) -> Result<Value, String> {
        self.request("GET", path, None, true).await
    }

    async fn authed(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
        let origin = base();
        let token = self
            .session
            .token(&origin)
            .ok_or_else(|| "请先登录".to_string())?;
        edge(&origin, method, path, body, Some(&token)).await
    }

    /// 游客也能发起的 POST（播放地址接口就是这一类）：有 token 就带上，没有也放行。
    async fn post_guest(&self, path: &str, body: Value) -> Result<Value, String> {
        self.request("POST", path, Some(body), true).await
    }

    /// 完全不带 token 的 POST：登录态过期时播放接口会回 401，
    /// 而同一接口游客可达，故播放失败后用它兜底重试。
    async fn post_anonymous(&self, path: &str, body: Value) -> Result<Value, String> {
        self.request("POST", path, Some(body), false).await
    }
}

/// 从播放回包里取第一条可播地址。
///
/// 新版（`POST /api/videos/{id}/episodes/{ep}/playback`）返回
/// `streams.main` / `streams.hevc`；帖子回包返回 `videos[0].url`；
/// 老版 `video_url` 仍作为最后兜底。
fn pick_stream(v: &Value) -> Option<String> {
    let candidates = [
        v.pointer("/streams/main"),
        v.pointer("/streams/preview"),
        v.pointer("/videos/0/url"),
        v.pointer("/video_url"),
    ];
    candidates
        .iter()
        .flatten()
        .filter_map(|x| x.as_str())
        .find(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
}

/// 登记回包里的 CDN 鉴权头（`cdn.authKey/authValue/app`），供媒体代理使用。
fn remember_cdn(v: &Value) {
    let cdn = v.get("cdn").unwrap_or(&Value::Null);
    let get = |k: &str| {
        cdn.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let (key, value, app) = (get("authKey"), get("authValue"), get("app"));
    if key.is_empty() || value.is_empty() || app.is_empty() {
        return;
    }
    crate::net::set_media_headers(vec![(key, value), ("x-cdn-app".into(), app)]);
}

/// API/运行错误与自检统一写入 debug.log，每行附 RFC 3339 UTC 时间和进程编号。
#[tauri::command]
pub async fn debug_log(app: tauri::AppHandle, msg: String) -> Result<(), String> {
    use tauri::Manager;
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    crate::logging::append_debug(&dir, &msg)
}

/// 网络自检：系统代理 / DNS / 连通性快照，用于远程定位「打不开」。
#[tauri::command]
pub async fn net_diag() -> Result<Value, String> {
    Ok(crate::net::diagnose().await)
}

/* ───────────────────────── 线路（数据源） ───────────────────────── */

/// 当前线路 + 固定线路清单（镜像线路另外按需拉取）。
#[tauri::command]
pub async fn line_state() -> Result<Value, String> {
    Ok(json!({
        "base": base(),
        "default": crate::net::DEFAULT_BASE,
        "fixed": crate::lines::fixed(),
    }))
}

/// 手动切换线路：立即生效并落盘（下次启动沿用）。
#[tauri::command]
pub async fn line_set(state: State<'_, Api>, url: String) -> Result<String, String> {
    let previous = base();
    let next = crate::net::set_base(&url)?;
    if previous != next {
        state.session.clear();
    }
    Ok(next)
}

/// 从地址发布页抓镜像线路（只在用户点开「线路」时调用）。
#[tauri::command]
pub async fn line_mirrors() -> Result<Value, String> {
    // 用户手动点「刷新 / 打开线路」时重新读一次系统代理：代理软件开关过之后旧客户端会卡死
    crate::net::refresh_client();
    crate::lines::mirrors().await
}

/// 可达性探测：只报结果，不做自动检查 / 自动切换。
#[tauri::command]
pub async fn line_probe(urls: Vec<String>) -> Result<Value, String> {
    crate::net::refresh_client();
    Ok(crate::lines::probe(urls).await)
}

/* ───────────────────────── 更新检查 ───────────────────────── */

const REPO: &str = "Minireel/HGhub";

fn ver_parts(v: &str) -> Vec<u64> {
    v.trim()
        .trim_start_matches(['v', 'V'])
        .split(['.', '-', '+'])
        .map(|s| s.trim().parse::<u64>().unwrap_or(0))
        .collect()
}

/// 只比较数字段：`v1.2.0` > `1.1.9`；解析不出的段按 0 处理。
fn is_newer(latest: &str, current: &str) -> bool {
    let (a, b) = (ver_parts(latest), ver_parts(current));
    for i in 0..a.len().max(b.len()) {
        let x = *a.get(i).unwrap_or(&0);
        let y = *b.get(i).unwrap_or(&0);
        if x != y {
            return x > y;
        }
    }
    false
}

/// 对比 GitHub Release 的 tag 与当前版本（未认证 60 次/小时/IP，够用）。
#[tauri::command]
pub async fn check_update() -> Result<Value, String> {
    let current = env!("CARGO_PKG_VERSION").to_string();
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let resp = crate::net::get(
        &url,
        std::time::Duration::from_secs(12),
        Some("application/vnd.github+json"),
        None,
    )
    .await?;

    let status = resp.status();
    if status.as_u16() == 404 {
        // 还没发过 release
        return Ok(json!({
            "current": current, "latest": "", "has_update": false,
            "url": format!("https://github.com/{REPO}/releases"),
        }));
    }
    if !status.is_success() {
        return Err(format!("GitHub 返回 HTTP {status}"));
    }

    let v: Value = resp.json().await.map_err(|e| crate::net::err_text(&e))?;
    let tag = v
        .get("tag_name")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let html = v
        .get("html_url")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("https://github.com/{REPO}/releases"));
    let notes = v.get("body").and_then(|x| x.as_str()).unwrap_or("");

    Ok(json!({
        "current": current,
        "latest": tag.trim_start_matches(['v', 'V']).to_string(),
        "tag": tag,
        "has_update": !tag.is_empty() && is_newer(&tag, &current),
        "url": html,
        "name": v.get("name").and_then(|x| x.as_str()).unwrap_or(""),
        "published_at": v.get("published_at").and_then(|x| x.as_str()).unwrap_or(""),
        "notes": notes.chars().take(800).collect::<String>(),
    }))
}

/// 用系统默认浏览器打开链接（只允许 http/https）。
#[tauri::command]
pub async fn open_url(app: tauri::AppHandle, url: String) -> Result<(), String> {
    let target = crate::network_policy::parse_target(&url)?;
    // 固定使用默认处理器；不向前端暴露可指定程序的 opener 命令。
    app.opener()
        .open_url(target.as_str(), None::<&str>)
        .map_err(|e| e.to_string())
}

/* ───────────────────────── 会话 ───────────────────────── */

#[tauri::command]
pub async fn app_boot(state: State<'_, Api>) -> Result<Value, String> {
    let origin = base();
    Ok(json!({
        "user": state.session.user(&origin),
        "logged_in": state.session.token(&origin).is_some(),
        "base": origin,
        "strict_security": crate::network_policy::strict_security(),
        "cli_relaxed": crate::network_policy::cli_strict_override() == Some(false),
    }))
}

/// 切换严格安全模式（关闭后回退到兼容清洗与网络守卫模式，立即生效并落盘）。
#[tauri::command]
pub async fn security_set(strict: bool) -> Result<bool, String> {
    crate::network_policy::set_strict_security(strict)?;
    crate::net::refresh_client();
    crate::playback_log::record(
        "security.mode_changed",
        json!({"strict": crate::network_policy::strict_security()}),
    );
    Ok(crate::network_policy::strict_security())
}

#[tauri::command]
pub async fn api_login(
    state: State<'_, Api>,
    username: String,
    password: String,
) -> Result<Value, String> {
    let origin = base();
    let data = edge(
        &origin,
        "POST",
        "/api/account/loginByPassword",
        Some(json!({ "username": username, "password": password })),
        None,
    )
    .await?;
    let token = data
        .get("token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "登录返回缺少 token".to_string())?
        .to_string();
    let user = data.get("user").cloned().unwrap_or(Value::Null);
    if base() != origin {
        return Err("登录期间线路已变化，请重新登录".into());
    }
    state.session.set(&origin, token, user.clone());
    Ok(json!({ "user": user }))
}

#[tauri::command]
pub async fn api_register(
    state: State<'_, Api>,
    username: String,
    password: String,
    email: String,
) -> Result<Value, String> {
    let origin = base();
    let mut body = json!({
        "username": username,
        "password": password,
        "confirm_password": password,
    });
    if !email.trim().is_empty() {
        body["email"] = json!(email);
    }
    let data = edge(
        &origin,
        "POST",
        "/api/account/registerByPassword",
        Some(body),
        None,
    )
    .await?;
    let token = data
        .get("token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "注册返回缺少 token".to_string())?
        .to_string();
    let user = data.get("user").cloned().unwrap_or(Value::Null);
    if base() != origin {
        return Err("注册期间线路已变化，请重新登录".into());
    }
    state.session.set(&origin, token, user.clone());
    Ok(json!({ "user": user }))
}

#[tauri::command]
pub async fn api_logout(state: State<'_, Api>) -> Result<Value, String> {
    let origin = base();
    let token = state.session.token(&origin);
    let _ = edge(
        &origin,
        "POST",
        "/api/account/logout",
        None,
        token.as_deref(),
    )
    .await;
    state.session.clear();
    Ok(json!({ "ok": true }))
}

#[tauri::command]
pub async fn api_me(state: State<'_, Api>) -> Result<Value, String> {
    let origin = base();
    let token = state.session.token(&origin);
    let me = edge(&origin, "GET", "/api/account/me", None, token.as_deref()).await?;
    if base() != origin {
        return Err("读取账号期间线路已变化".into());
    }
    if let Some(token) = state.session.token(&origin) {
        state.session.set(&origin, token, me.clone());
    }
    Ok(me)
}

/* ───────────────────────── 列表 ───────────────────────── */

#[tauri::command]
pub async fn api_feed(state: State<'_, Api>, page: u32, size: u32) -> Result<Value, String> {
    state
        .get(&format!("/api/videos?page={page}&size={size}"))
        .await
}

#[tauri::command]
pub async fn api_category(
    state: State<'_, Api>,
    cate: String,
    page: u32,
    size: u32,
) -> Result<Value, String> {
    state
        .get(&format!(
            "/api/videos/category/{cate}?page={page}&size={size}"
        ))
        .await
}

/// 站点首页板块接口（`/api/home/latest`、`/api/home/recommends`）返回
/// `{items,total,page,size}`，与 `/api/videos` 的 `{items,pagination}` 不同，
/// 在此归一化成应用统一的分页形状，前端列表逻辑可直接复用。
/// 另需补全封面：home 接口的 cover 是相对路径（`/upload_01/...`），而
/// feed/分类接口返回的是图片 CDN 绝对地址；相对路径经前端本地协议取图
/// 必然失败（v1.2.6/1.2.7 板块图片全灭即此因）。在此补成绝对地址——
/// 域名与其它接口一致（pic.gwvoos.com，/api/videos 返回的签名封面即此域名），
/// 该 CDN 不带签名参数也可访问（2026-12-09 实测 200；
/// 旧域名 pic.qnlycc.cn、pic.adjykj.com 均已断连，板块封面全黑即此因）。
fn normalize_home_page(mut data: Value, page: u32, size: u32) -> Value {
    let total = data.get("total").and_then(Value::as_u64).unwrap_or(0);
    let pages = if size > 0 {
        total.div_ceil(u64::from(size))
    } else {
        0
    };
    if let Some(obj) = data.as_object_mut() {
        obj.insert(
            "pagination".into(),
            json!({ "page": page, "size": size, "total": total, "pages": pages }),
        );
    }
    const IMG_CDN: &str = "https://pic.gwvoos.com";
    if let Some(items) = data.get_mut("items").and_then(Value::as_array_mut) {
        for item in items.iter_mut() {
            if let Some(cover) = item.get_mut("cover") {
                if let Some(s) = cover.as_str() {
                    if s.starts_with('/') {
                        *cover = Value::String(format!("{IMG_CDN}{s}"));
                    } else if !s.is_empty() && !s.starts_with("http") {
                        *cover = Value::String(format!("{IMG_CDN}/{s}"));
                    }
                }
            }
        }
    }
    data
}

/// 首页板块接口偶发断连时，备用走 `/api/videos` 的排序列表。
/// `/api/videos` 不下发 `badge`，但有 `is_original`；在此补回角标，
/// 「黄果原创」页按 badge 过滤上新列表的逻辑才能继续工作。
fn normalize_video_fallback(mut data: Value) -> Value {
    if let Some(items) = data.get_mut("items").and_then(Value::as_array_mut) {
        for item in items.iter_mut() {
            let Some(obj) = item.as_object_mut() else {
                continue;
            };
            let is_original = obj
                .get("is_original")
                .is_some_and(|v| v.as_i64() == Some(1) || v.as_bool() == Some(true));
            let badge_empty = obj
                .get("badge")
                .and_then(Value::as_str)
                .is_none_or(|s| s.trim().is_empty());
            if is_original && badge_empty {
                obj.insert("badge".into(), json!("黄果原创"));
            }
            if obj.get("description").is_none() {
                if let Some(desc) = obj.get("desc").cloned() {
                    obj.insert("description".into(), desc);
                }
            }
            if obj.get("total_episodes").is_none() {
                if let Some(count) = obj.get("episode_count").cloned() {
                    obj.insert("total_episodes".into(), count);
                }
            }
        }
    }
    data
}

async fn home_section_with_fallback(
    state: &Api,
    primary_path: &str,
    fallback_sort: &str,
    page: u32,
    size: u32,
) -> Result<Value, String> {
    match state.get(primary_path).await {
        Ok(data) => Ok(normalize_home_page(data, page, size)),
        Err(primary_err) => {
            // 站点 /api/home/* 近期经常在响应中途断连（TCP connect / incomplete read），
            // 而 /api/videos 同一线路可用。板块菜单不能因此整页打不开：
            // 最近上新备用 sort=new，精选推荐备用 sort=hot，均可分页。
            match state
                .get(&format!(
                    "/api/videos?page={page}&size={size}&sort={fallback_sort}"
                ))
                .await
            {
                Ok(data) => Ok(normalize_video_fallback(data)),
                Err(_) => Err(primary_err),
            }
        }
    }
}

/// 首页板块 · 最近上新（站点同名接口，按发布时间倒序、可分页）
#[tauri::command]
pub async fn api_home_latest(
    state: State<'_, Api>,
    page: u32,
    size: u32,
) -> Result<Value, String> {
    home_section_with_fallback(
        &state,
        &format!("/api/home/latest?page={page}&size={size}"),
        "new",
        page,
        size,
    )
    .await
}

/// 首页板块 · 精选推荐（站点同名接口，站方推荐列表、可分页）
#[tauri::command]
pub async fn api_home_recommends(
    state: State<'_, Api>,
    page: u32,
    size: u32,
) -> Result<Value, String> {
    home_section_with_fallback(
        &state,
        &format!("/api/home/recommends?page={page}&size={size}"),
        "hot",
        page,
        size,
    )
    .await
}

#[tauri::command]
pub async fn api_rank(state: State<'_, Api>, kind: String) -> Result<Value, String> {
    let kind = match kind.as_str() {
        "recommend" | "potential" => kind,
        _ => "hot".to_string(),
    };
    state.get(&format!("/api/ranks/{kind}")).await
}

#[tauri::command]
pub async fn api_search(
    state: State<'_, Api>,
    q: String,
    page: u32,
    size: u32,
) -> Result<Value, String> {
    let encoded: String = url::form_urlencoded::byte_serialize(q.as_bytes()).collect();
    state
        .get(&format!("/api/search?q={encoded}&page={page}&size={size}"))
        .await
}

#[tauri::command]
pub async fn api_posts(state: State<'_, Api>, page: u32, size: u32) -> Result<Value, String> {
    state
        .get(&format!("/api/posts?page={page}&size={size}"))
        .await
}

#[tauri::command]
pub async fn api_post(state: State<'_, Api>, id: i64) -> Result<Value, String> {
    let mut detail = state.get(&format!("/api/posts/{id}")).await?;
    // 帖子详情已不再内联 video_url：单独向 playback 接口要，取到就注入回详情，
    // 前端（Feed / Posts / hasVideo 判断）无需改动。
    let has_url = detail
        .get("video_url")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    if !has_url {
        if let Ok(play) = state
            .post_guest(&format!("/api/posts/{id}/playback"), json!({}))
            .await
        {
            if let Some(url) = pick_stream(&play) {
                remember_cdn(&play);
                if let Some(obj) = detail.as_object_mut() {
                    obj.insert("video_url".into(), json!(url));
                }
            }
        }
    }
    Ok(detail)
}

/// 吃瓜帖子播放地址：`POST /api/posts/{id}/playback` → `videos[0].url`。
#[tauri::command]
pub async fn api_post_play(state: State<'_, Api>, id: i64) -> Result<Value, String> {
    let path = format!("/api/posts/{id}/playback");
    let play = match state.post_guest(&path, json!({})).await {
        Ok(v) if pick_stream(&v).is_some() => v,
        _ => state.post_anonymous(&path, json!({})).await?,
    };
    let url = pick_stream(&play).ok_or_else(|| "暂无播放地址".to_string())?;
    remember_cdn(&play);
    Ok(json!({
        "id": id,
        "ep_num": 0,
        "duration": 0,
        "title": "",
        "video_url": url,
        "video_url_hevc": "",
    }))
}

/* ───────────────────────── 详情 / 播放 ───────────────────────── */

#[tauri::command]
pub async fn api_video(state: State<'_, Api>, id: i64) -> Result<Value, String> {
    state.get(&format!("/api/videos/{id}")).await
}

/// 播放地址。
///
/// 上游 2026-11 换了播放协议：原来 `GET /api/videos/{id}/play?ep=N` 返回
/// `video_url`，现在这个接口只回空串（客户端于是报「暂无播放地址」）。
/// 新接口是 `POST /api/videos/{id}/episodes/{ep}/playback`，游客可用，
/// 回包 `streams.main` 就是签好名的 m3u8。老接口留作兜底。
#[tauri::command]
pub async fn api_play(state: State<'_, Api>, id: i64, ep: u32) -> Result<Value, String> {
    let path = format!("/api/videos/{id}/episodes/{ep}/playback");
    // 播放 POST 在网络层不自动重试，且登录态过期会让游客可达的接口回 401；
    // 故依次试：带 token → 不带 token → 带 token。失败时网络层会翻转
    // 代理/直连模式，后一次尝试自动换一条路。旧 GET 接口只回空 video_url，
    // 不能再拿它兜底把真实错误盖成「暂无播放地址」。
    let mut modern = state.post_guest(&path, json!({})).await;
    if modern.as_ref().ok().and_then(pick_stream).is_none() {
        modern = state.post_anonymous(&path, json!({})).await;
    }
    if modern.as_ref().ok().and_then(pick_stream).is_none() {
        modern = state.post_guest(&path, json!({})).await;
    }
    if let Ok(data) = &modern {
        if let Some(url) = pick_stream(data) {
            remember_cdn(data);
            let text = |k: &str| {
                data.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            };
            return Ok(json!({
                "id": data.get("id").cloned().unwrap_or(json!(id)),
                "ep_num": data.get("ep").cloned().unwrap_or(json!(ep)),
                "duration": data.get("duration").cloned().unwrap_or(json!(0)),
                "title": text("title"),
                "video_url": url,
                "video_url_hevc": data
                    .pointer("/streams/hevc")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            }));
        }
    }
    match modern {
        Err(e) => Err(e),
        Ok(_) => Err("暂无播放地址".to_string()),
    }
}

/* ───────────────────────── 评论 / 互动 ───────────────────────── */

#[tauri::command]
pub async fn api_comments(
    state: State<'_, Api>,
    id: i64,
    ep: u32,
    page: u32,
    size: u32,
) -> Result<Value, String> {
    state
        .get(&format!(
            "/api/videos/{id}/comments?ep={ep}&page={page}&size={size}"
        ))
        .await
}

#[tauri::command]
pub async fn api_comment_send(
    state: State<'_, Api>,
    id: i64,
    ep: u32,
    text: String,
    reply_id: Option<i64>,
) -> Result<Value, String> {
    let mut body = json!({ "text": text });
    let path = match reply_id {
        Some(rid) if rid > 0 => {
            body["reply_id"] = json!(rid);
            format!("/api/videos/{id}/comments")
        }
        _ => format!("/api/videos/{id}/comments?ep={ep}"),
    };
    state.authed("POST", &path, Some(body)).await
}

#[tauri::command]
pub async fn api_like(state: State<'_, Api>, id: i64, ep: u32, on: bool) -> Result<Value, String> {
    let method = if on { "POST" } else { "DELETE" };
    state
        .authed(method, &format!("/api/videos/{id}/like?ep={ep}"), None)
        .await
}

#[tauri::command]
pub async fn api_collect(state: State<'_, Api>, id: i64, on: bool) -> Result<Value, String> {
    let method = if on { "POST" } else { "DELETE" };
    state
        .authed(method, &format!("/api/videos/{id}/collect"), None)
        .await
}

#[tauri::command]
pub async fn api_follow(state: State<'_, Api>, uid: i64, on: bool) -> Result<Value, String> {
    let method = if on { "POST" } else { "DELETE" };
    state
        .authed(method, &format!("/api/users/{uid}/follow"), None)
        .await
}

/* ───────────────────────── 本地缓存 ───────────────────────── */

#[tauri::command]
pub async fn cache_clear() -> Result<(), String> {
    crate::media::clear_caches();
    Ok(())
}

/* ───────────────────────── 吃瓜帖子互动 ───────────────────────── */

#[tauri::command]
pub async fn api_post_like(state: State<'_, Api>, id: i64, on: bool) -> Result<Value, String> {
    let method = if on { "POST" } else { "DELETE" };
    state
        .authed(method, &format!("/api/posts/{id}/like"), None)
        .await
}

#[tauri::command]
pub async fn api_post_collect(state: State<'_, Api>, id: i64, on: bool) -> Result<Value, String> {
    let method = if on { "POST" } else { "DELETE" };
    state
        .authed(method, &format!("/api/posts/{id}/collect"), None)
        .await
}

#[tauri::command]
pub async fn api_post_comments(
    state: State<'_, Api>,
    id: i64,
    page: u32,
    size: u32,
) -> Result<Value, String> {
    state
        .get(&format!("/api/posts/{id}/comments?page={page}&size={size}"))
        .await
}
#[cfg(test)]
mod tests {
    use super::{is_newer, normalize_video_fallback};
    use serde_json::{json, Value};

    #[test]
    fn video_fallback_restores_original_badge() {
        let data = normalize_video_fallback(json!({
            "items": [
                {"id": 1, "is_original": 1, "episode_count": 12},
                {"id": 2, "is_original": 0, "badge": "", "desc": "简介"}
            ],
            "pagination": {"page": 1, "size": 20, "total": 2, "pages": 1}
        }));
        assert_eq!(data["items"][0]["badge"], "黄果原创");
        assert_eq!(data["items"][0]["total_episodes"], 12);
        assert_eq!(data["items"][1]["badge"], "");
        assert_eq!(data["items"][1]["description"], "简介");
    }

    #[test]
    fn frontend_cannot_bypass_url_policy_with_opener_commands() {
        let capability: Value =
            serde_json::from_str(include_str!("../capabilities/default.json")).unwrap();
        for permission in capability["permissions"].as_array().unwrap() {
            let name = permission
                .as_str()
                .or_else(|| permission["identifier"].as_str())
                .unwrap();
            assert!(
                !name.starts_with("opener:"),
                "frontend opener command exposed: {name}"
            );
        }
    }

    #[test]
    fn external_links_are_urls_not_shell_commands() {
        for raw in [
            "https://example.com/|calc.exe",
            "https://example.com/?a=1&b=2",
            "https://example.com/%25PATH%25",
            "https://example.com/%VAR%",
        ] {
            assert!(crate::network_policy::parse_target(raw).is_ok());
        }
        for raw in [
            "file:///etc/passwd",
            "mailto:user@example.com",
            "tel:123",
            "data:text/html,test",
            "javascript:alert(1)",
            "https://example.com/\0cmd",
            "https://user:password@example.com/",
        ] {
            assert!(crate::network_policy::parse_target(raw).is_err());
        }
    }

    #[test]
    fn compares_versions() {
        assert!(is_newer("v1.0.2", "1.0.1"));
        assert!(is_newer("v1.1", "1.0.9"));
        assert!(is_newer("1.0.10", "1.0.9"));
        assert!(!is_newer("v1.0.1", "1.0.1"));
        assert!(!is_newer("v0.9.9", "1.0.1"));
        assert!(!is_newer("", "1.0.1"));
    }
}
