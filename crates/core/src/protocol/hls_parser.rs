use crate::engine::speed_limiter::SpeedLimiter;
use crate::error::{CoreError, Result};
use crate::protocol::http_client::HttpClient;
use crate::storage::muxer::{
    build_stream_remux_args, build_ts_concat_args, concatenate_binary_files,
    resolve_ffmpeg_binary, run_ffmpeg_hidden, write_concat_manifest,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use url::Url;

const HLS_CONCURRENCY: usize = 12;

#[derive(Debug, Clone, PartialEq)]
pub struct HlsSegment {
    pub sequence: u64,
    pub duration_secs: f64,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HlsVariant {
    pub bandwidth: u64,
    pub resolution: Option<(u32, u32)>,
    pub uri: String,
    pub audio_group: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HlsAudioTrack {
    pub group_id: String,
    pub name: String,
    pub uri: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HlsMediaPlaylist {
    pub init_segment_uri: Option<String>,
    pub segments: Vec<HlsSegment>,
    pub is_fmp4: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HlsPlaylist {
    Master {
        variants: Vec<HlsVariant>,
        audio_tracks: Vec<HlsAudioTrack>,
    },
    Media(HlsMediaPlaylist),
}

pub fn parse_m3u8(base_url: &str, manifest_text: &str) -> Result<HlsPlaylist> {
    let base = Url::parse(base_url)?;
    let lines: Vec<&str> = manifest_text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();

    if !lines.first().map(|l| l.starts_with("#EXTM3U")).unwrap_or(false) {
        return Err(CoreError::Protocol("Invalid M3U8 header".into()));
    }
    check_drm_encryption(&lines)?;

    let is_master = lines
        .iter()
        .any(|l| l.starts_with("#EXT-X-STREAM-INF") || l.starts_with("#EXT-X-MEDIA:"));
    if is_master {
        parse_master_playlist(&base, &lines)
    } else {
        parse_media_playlist(&base, &lines)
    }
}

fn check_drm_encryption(lines: &[&str]) -> Result<()> {
    for line in lines {
        if let Some(attrs) = line.strip_prefix("#EXT-X-KEY:") {
            let method = parse_attr_str(attrs, "METHOD").unwrap_or_default();
            if !method.is_empty() && !method.eq_ignore_ascii_case("NONE") {
                return Err(CoreError::Protocol(format!(
                    "Encrypted/DRM HLS stream unsupported (METHOD={method})"
                )));
            }
        }
    }
    Ok(())
}

fn parse_master_playlist(base: &Url, lines: &[&str]) -> Result<HlsPlaylist> {
    let mut variants = Vec::new();
    let mut audio_tracks = Vec::new();
    let mut idx = 0;

    while idx < lines.len() {
        let line = lines[idx];
        if let Some(attrs) = line.strip_prefix("#EXT-X-MEDIA:") {
            if let Some(track) = parse_audio_media_tag(base, attrs)? {
                audio_tracks.push(track);
            }
        } else if let Some(attrs) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let bandwidth = parse_attr_u64(attrs, "BANDWIDTH").unwrap_or(0);
            let resolution = parse_resolution_attr(attrs);
            let audio_group = parse_attr_str(attrs, "AUDIO");
            if idx + 1 < lines.len() && !lines[idx + 1].starts_with('#') {
                let uri = resolve_uri(base, lines[idx + 1])?;
                variants.push(HlsVariant {
                    bandwidth,
                    resolution,
                    uri,
                    audio_group,
                });
                idx += 2;
                continue;
            }
        }
        idx += 1;
    }
    Ok(HlsPlaylist::Master {
        variants,
        audio_tracks,
    })
}

fn parse_audio_media_tag(base: &Url, attrs: &str) -> Result<Option<HlsAudioTrack>> {
    let media_type = parse_attr_str(attrs, "TYPE").unwrap_or_default();
    if !media_type.eq_ignore_ascii_case("AUDIO") {
        return Ok(None);
    }
    let Some(raw_uri) = parse_attr_str(attrs, "URI") else {
        return Ok(None);
    };
    let group_id = parse_attr_str(attrs, "GROUP-ID").unwrap_or_default();
    let name = parse_attr_str(attrs, "NAME").unwrap_or_else(|| "audio".into());
    let is_default = parse_attr_str(attrs, "DEFAULT")
        .map(|v| v.eq_ignore_ascii_case("YES"))
        .unwrap_or(false);
    Ok(Some(HlsAudioTrack {
        group_id,
        name,
        uri: resolve_uri(base, &raw_uri)?,
        is_default,
    }))
}

fn parse_media_playlist(base: &Url, lines: &[&str]) -> Result<HlsPlaylist> {
    let mut segments = Vec::new();
    let mut init_segment_uri = None;
    let mut seq = 0u64;

    for line in lines {
        if let Some(val) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            seq = val.trim().parse::<u64>().unwrap_or(0);
        } else if let Some(attrs) = line.strip_prefix("#EXT-X-MAP:") {
            if let Some(raw_uri) = parse_attr_str(attrs, "URI") {
                init_segment_uri = Some(resolve_uri(base, &raw_uri)?);
            }
        }
    }

    let mut idx = 0;
    while idx < lines.len() {
        if let Some(inf) = lines[idx].strip_prefix("#EXTINF:") {
            let dur_str = inf.split(',').next().unwrap_or("0");
            let duration_secs = dur_str.trim().parse::<f64>().unwrap_or(0.0);
            if idx + 1 < lines.len() && !lines[idx + 1].starts_with('#') {
                let uri = resolve_uri(base, lines[idx + 1])?;
                segments.push(HlsSegment {
                    sequence: seq,
                    duration_secs,
                    uri,
                });
                seq += 1;
                idx += 2;
                continue;
            }
        }
        idx += 1;
    }

    let is_fmp4 = init_segment_uri.is_some()
        || segments
            .first()
            .map(|s| {
                let path = s.uri.split('?').next().unwrap_or(&s.uri).to_ascii_lowercase();
                path.ends_with(".m4s") || path.ends_with(".mp4")
            })
            .unwrap_or(false);

    Ok(HlsPlaylist::Media(HlsMediaPlaylist {
        init_segment_uri,
        segments,
        is_fmp4,
    }))
}

pub fn select_best_variant_and_audio(
    variants: &[HlsVariant],
    audio_tracks: &[HlsAudioTrack],
) -> Result<(HlsVariant, Option<HlsAudioTrack>)> {
    let best = variants
        .iter()
        .max_by_key(|v| v.bandwidth)
        .cloned()
        .ok_or_else(|| CoreError::Protocol("Empty HLS master playlist".into()))?;

    let selected_audio = best.audio_group.as_ref().and_then(|grp| {
        audio_tracks
            .iter()
            .filter(|a| a.group_id == *grp)
            .max_by_key(|a| u8::from(a.is_default))
            .cloned()
    });
    Ok((best, selected_audio))
}

fn resolve_uri(base: &Url, raw: &str) -> Result<String> {
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return Ok(raw.to_string());
    }
    Ok(base.join(raw)?.to_string())
}

fn parse_attr_list(attrs: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in attrs.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
        }
        if ch == ',' && !in_quotes {
            push_kv(&mut out, &cur);
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    if !cur.trim().is_empty() {
        push_kv(&mut out, &cur);
    }
    out
}

fn push_kv(out: &mut Vec<(String, String)>, pair: &str) {
    if let Some((k, v)) = pair.trim().split_once('=') {
        out.push((
            k.trim().to_ascii_uppercase(),
            v.trim().trim_matches('"').to_string(),
        ));
    }
}

fn parse_attr_str(attrs: &str, key: &str) -> Option<String> {
    let upper = key.to_ascii_uppercase();
    parse_attr_list(attrs)
        .into_iter()
        .find(|(k, _)| k == &upper)
        .map(|(_, v)| v)
}

fn parse_attr_u64(attrs: &str, key: &str) -> Option<u64> {
    parse_attr_str(attrs, key)?.parse::<u64>().ok()
}

fn parse_resolution_attr(attrs: &str) -> Option<(u32, u32)> {
    let val = parse_attr_str(attrs, "RESOLUTION")?;
    let (w, h) = val.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

pub fn hls_temp_dir(target_path: &Path) -> PathBuf {
    let mut os = target_path.as_os_str().to_os_string();
    os.push(".hls_tmp");
    PathBuf::from(os)
}

pub async fn download_hls_stream(
    http: &Arc<HttpClient>,
    manifest_url: &str,
    headers: &HashMap<String, String>,
    target_path: &Path,
    limiter: &Arc<SpeedLimiter>,
    downloaded_counter: &Arc<AtomicU64>,
    cancel_flag: &Arc<AtomicBool>,
) -> Result<()> {
    let ffmpeg_bin = resolve_ffmpeg_binary(None)?;
    let (video_pl, audio_pl_opt) = resolve_playlists(http, manifest_url, headers).await?;
    let tmp_dir = hls_temp_dir(target_path);
    tokio::fs::create_dir_all(&tmp_dir).await?;

    let video_files = download_track_segments(
        http,
        &video_pl,
        headers,
        &tmp_dir,
        "v",
        limiter,
        downloaded_counter,
        cancel_flag,
    )
    .await?;

    let audio_stream_path = if let Some(ref audio_pl) = audio_pl_opt {
        let a_files = download_track_segments(
            http,
            audio_pl,
            headers,
            &tmp_dir,
            "a",
            limiter,
            downloaded_counter,
            cancel_flag,
        )
        .await?;
        Some(assemble_track_input(&tmp_dir, "audio", audio_pl.is_fmp4, &a_files).await?)
    } else {
        None
    };

    remux_to_mp4(
        &ffmpeg_bin,
        &tmp_dir,
        &video_pl,
        &video_files,
        audio_stream_path.as_deref(),
        target_path,
    )
    .await?;

    let _ = tokio::fs::remove_dir_all(&tmp_dir).await;
    Ok(())
}

async fn resolve_playlists(
    http: &HttpClient,
    manifest_url: &str,
    headers: &HashMap<String, String>,
) -> Result<(HlsMediaPlaylist, Option<HlsMediaPlaylist>)> {
    let resp = http.fetch_range(manifest_url, headers, 0, None).await?;
    let body = resp.text().await?;
    match parse_m3u8(manifest_url, &body)? {
        HlsPlaylist::Media(media) => Ok((media, None)),
        HlsPlaylist::Master {
            variants,
            audio_tracks,
        } => {
            let (best_var, audio_opt) = select_best_variant_and_audio(&variants, &audio_tracks)?;
            let v_media = fetch_media_playlist(http, &best_var.uri, headers).await?;
            let a_media = if let Some(a_track) = audio_opt {
                Some(fetch_media_playlist(http, &a_track.uri, headers).await?)
            } else {
                None
            };
            Ok((v_media, a_media))
        }
    }
}

async fn fetch_media_playlist(
    http: &HttpClient,
    url: &str,
    headers: &HashMap<String, String>,
) -> Result<HlsMediaPlaylist> {
    let resp = http.fetch_range(url, headers, 0, None).await?;
    let text = resp.text().await?;
    match parse_m3u8(url, &text)? {
        HlsPlaylist::Media(m) => Ok(m),
        HlsPlaylist::Master { .. } => {
            Err(CoreError::Protocol("Nested master playlist unsupported".into()))
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn download_track_segments(
    http: &Arc<HttpClient>,
    playlist: &HlsMediaPlaylist,
    headers: &HashMap<String, String>,
    tmp_dir: &Path,
    prefix: &str,
    limiter: &Arc<SpeedLimiter>,
    counter: &Arc<AtomicU64>,
    cancel_flag: &Arc<AtomicBool>,
) -> Result<(Option<PathBuf>, Vec<PathBuf>)> {
    let ext = if playlist.is_fmp4 { "m4s" } else { "ts" };
    let init_path = if let Some(ref init_uri) = playlist.init_segment_uri {
        let p = tmp_dir.join(format!("{prefix}_init.mp4"));
        fetch_segment_to_disk(http, init_uri, headers, &p, limiter, counter, cancel_flag).await?;
        Some(p)
    } else {
        None
    };

    let sem = Arc::new(Semaphore::new(HLS_CONCURRENCY));
    let mut join_set = JoinSet::new();
    let mut ordered_paths = Vec::with_capacity(playlist.segments.len());

    for (idx, seg) in playlist.segments.iter().enumerate() {
        let seg_path = tmp_dir.join(format!("{prefix}_seg_{idx:05}.{ext}"));
        ordered_paths.push(seg_path.clone());
        if seg_path.is_file() {
            continue;
        }
        let permit = Arc::clone(&sem);
        let http_c = Arc::clone(http);
        let lim_c = Arc::clone(limiter);
        let cnt_c = Arc::clone(counter);
        let cancel_c = Arc::clone(cancel_flag);
        let uri = seg.uri.clone();
        let hdrs = headers.clone();

        join_set.spawn(async move {
            let _guard = permit
                .acquire()
                .await
                .map_err(|_| CoreError::Cancelled)?;
            fetch_segment_to_disk(&http_c, &uri, &hdrs, &seg_path, &lim_c, &cnt_c, &cancel_c).await
        });
    }

    while let Some(res) = join_set.join_next().await {
        res.map_err(|e| CoreError::Protocol(e.to_string()))??;
    }
    Ok((init_path, ordered_paths))
}

async fn fetch_segment_to_disk(
    http: &HttpClient,
    uri: &str,
    headers: &HashMap<String, String>,
    dest: &Path,
    limiter: &SpeedLimiter,
    counter: &Arc<AtomicU64>,
    cancel_flag: &Arc<AtomicBool>,
) -> Result<()> {
    if cancel_flag.load(Ordering::Relaxed) {
        return Err(CoreError::Cancelled);
    }
    let resp = http.fetch_range(uri, headers, 0, None).await?;
    let bytes = resp.bytes().await?;
    limiter.acquire(bytes.len()).await;
    tokio::fs::write(dest, &bytes).await?;
    counter.fetch_add(bytes.len() as u64, Ordering::Relaxed);
    Ok(())
}

async fn assemble_track_input(
    tmp_dir: &Path,
    label: &str,
    is_fmp4: bool,
    files: &(Option<PathBuf>, Vec<PathBuf>),
) -> Result<PathBuf> {
    let ext = if is_fmp4 { "mp4" } else { "ts" };
    let combined = tmp_dir.join(format!("assembled_{label}.{ext}"));
    concatenate_binary_files(files.0.as_deref(), &files.1, &combined).await?;
    Ok(combined)
}

async fn remux_to_mp4(
    ffmpeg_bin: &Path,
    tmp_dir: &Path,
    video_pl: &HlsMediaPlaylist,
    video_files: &(Option<PathBuf>, Vec<PathBuf>),
    audio_stream: Option<&Path>,
    output_mp4: &Path,
) -> Result<()> {
    let args = if !video_pl.is_fmp4 && audio_stream.is_none() {
        let concat_txt = tmp_dir.join("concat.txt");
        write_concat_manifest(&concat_txt, &video_files.1).await?;
        build_ts_concat_args(&concat_txt, output_mp4)
    } else {
        let video_assembled =
            assemble_track_input(tmp_dir, "video", video_pl.is_fmp4, video_files).await?;
        build_stream_remux_args(&video_assembled, audio_stream, output_mp4)
    };
    run_ffmpeg_hidden(ffmpeg_bin, &args).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_relative_m3u8_url_resolution_and_fmp4_map() {
        let m3u8 = "#EXTM3U\n#EXT-X-MAP:URI=\"init/main.mp4\"\n#EXTINF:4.0,\n../chunks/seg0.m4s\n#EXTINF:4.0,\n/root/seg1.m4s\n";
        let parsed = parse_m3u8("https://cdn.example.com/hls/v1/stream.m3u8", m3u8).unwrap();
        match parsed {
            HlsPlaylist::Media(pl) => {
                assert!(pl.is_fmp4);
                assert_eq!(
                    pl.init_segment_uri.as_deref(),
                    Some("https://cdn.example.com/hls/v1/init/main.mp4")
                );
                assert_eq!(pl.segments[0].uri, "https://cdn.example.com/hls/chunks/seg0.m4s");
                assert_eq!(pl.segments[1].uri, "https://cdn.example.com/root/seg1.m4s");
            }
            _ => panic!("Expected media playlist"),
        }
    }

    #[test]
    fn test_master_playlist_variant_and_audio_selection() {
        let master = "#EXTM3U\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud-hi\",NAME=\"English\",DEFAULT=YES,URI=\"audio/en.m3u8\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=1280x720,AUDIO=\"aud-hi\"\n\
            720p/index.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=4500000,RESOLUTION=1920x1080,AUDIO=\"aud-hi\"\n\
            1080p/index.m3u8\n";
        let parsed = parse_m3u8("https://media.example.org/live/master.m3u8", master).unwrap();
        match parsed {
            HlsPlaylist::Master {
                variants,
                audio_tracks,
            } => {
                let (best, audio) =
                    select_best_variant_and_audio(&variants, &audio_tracks).unwrap();
                assert_eq!(best.bandwidth, 4_500_000);
                assert_eq!(best.uri, "https://media.example.org/live/1080p/index.m3u8");
                assert_eq!(
                    audio.unwrap().uri,
                    "https://media.example.org/live/audio/en.m3u8"
                );
            }
            _ => panic!("Expected master playlist"),
        }
    }

    #[test]
    fn test_ffmpeg_cli_argument_construction() {
        let concat_args = build_ts_concat_args(Path::new("C:/tmp/concat.txt"), Path::new("C:/out/video.mp4"));
        assert_eq!(
            concat_args,
            vec![
                "-y",
                "-f",
                "concat",
                "-safe",
                "0",
                "-i",
                "C:/tmp/concat.txt",
                "-c",
                "copy",
                "-bsf:a",
                "aac_adtstoasc",
                "-movflags",
                "+faststart",
                "C:/out/video.mp4"
            ]
        );

        let dual_args = build_stream_remux_args(
            Path::new("C:/tmp/v.mp4"),
            Some(Path::new("C:/tmp/a.mp4")),
            Path::new("C:/out/final.mp4"),
        );
        assert_eq!(
            dual_args,
            vec![
                "-y",
                "-i",
                "C:/tmp/v.mp4",
                "-i",
                "C:/tmp/a.mp4",
                "-c",
                "copy",
                "-movflags",
                "+faststart",
                "C:/out/final.mp4"
            ]
        );
    }
}
