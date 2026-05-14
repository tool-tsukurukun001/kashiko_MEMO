//! オフライン音声認識（Vosk）。WebView2 では Web Speech API が実質機能しないため、
//! WAV を Rust 側で日本語モデルに通します。

use base64::{engine::general_purpose::STANDARD as B64_STANDARD, Engine as _};
use hound::{SampleFormat, WavReader};
use std::{
    fs::File,
    io::{Cursor, Read, Seek},
    path::{Path, PathBuf},
    sync::Mutex,
};
use vosk::{CompleteResult, Model, Recognizer};

const MODEL_FOLDER: &str = "vosk-model-small-ja-0.22";
const MODEL_ZIP_URL: &str =
    "https://alphacephei.com/vosk/models/vosk-model-small-ja-0.22.zip";

static MODEL_GUARD: Mutex<Option<Model>> = Mutex::new(None);
static MODEL_DOWNLOAD_GUARD: Mutex<()> = Mutex::new(());

fn vosk_storage_dir() -> Result<PathBuf, String> {
    let base = dirs::data_local_dir().ok_or_else(|| "ローカル AppData が取得できません。".to_string())?;
    Ok(base.join("kashiko-memo").join("vosk"))
}

fn model_directory() -> Result<PathBuf, String> {
    Ok(vosk_storage_dir()?.join(MODEL_FOLDER))
}

fn marker_path() -> Result<PathBuf, String> {
    Ok(model_directory()?.join("graph").join("HCLr.fst"))
}

fn model_installed() -> bool {
    marker_path().map(|p| p.exists()).unwrap_or(false)
}

fn unzip_archive<R: Read + Seek>(
    reader: R,
    out_dir: &Path,
) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(reader).map_err(|e| format!("ZIP の読込に失敗: {e}"))?;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| format!("ZIP エントリ: {e}"))?;
        let enclosed = match file.enclosed_name() {
            Some(p) => p.to_owned(),
            None => continue,
        };
        let outpath = out_dir.join(&enclosed);
        if (*file.name()).ends_with('/') {
            std::fs::create_dir_all(&outpath).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(p) = outpath.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let mut outfile = File::create(&outpath).map_err(|e| e.to_string())?;
        std::io::copy(&mut file, &mut outfile).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// 初回起動〜初回録音終了までのどこかで呼ぶと、その間にモデル取得まで進みます。
pub fn prefetch_model() -> Result<(), String> {
    ensure_model()
}

fn ensure_model() -> Result<(), String> {
    if model_installed() {
        return Ok(());
    }

    let _only_one = MODEL_DOWNLOAD_GUARD
        .lock()
        .map_err(|_| "モデル取得のロックエラー.".to_string())?;
    if model_installed() {
        return Ok(());
    }

    let store = vosk_storage_dir()?;
    std::fs::create_dir_all(&store).map_err(|e| e.to_string())?;

    let mut resp = reqwest::blocking::get(MODEL_ZIP_URL).map_err(|e| format!("モデル ZIP のダウンロードに失敗: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "モデルサーバーが異常応答しました: {}",
            resp.status()
        ));
    }

    let mut body = Vec::new();
    resp.read_to_end(&mut body)
        .map_err(|e| format!("モデルファイルの読込に失敗: {e}"))?;

    let tmp = store.join(format!("{}.extract.tmp", MODEL_FOLDER));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;

    let reader = Cursor::new(body);
    unzip_archive(reader, &tmp).map_err(|e| {
        let _ = std::fs::remove_dir_all(&tmp);
        e
    })?;

    let expected = tmp.join(MODEL_FOLDER);
    if !expected.exists() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(format!(
            "ZIP 内容が想定と異なります（トップフォルダ {MODEL_FOLDER} がありません）。"
        ));
    }

    let final_dir = store.join(MODEL_FOLDER);
    if final_dir.exists() {
        std::fs::remove_dir_all(&final_dir).map_err(|e| e.to_string())?;
    }

    std::fs::rename(&expected, &final_dir).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&tmp);

    if !model_installed() {
        return Err("モデル展開後の検証に失敗しました。".to_string());
    }

    Ok(())
}

fn with_model<R, F: FnOnce(&Model) -> Result<R, String>>(f: F) -> Result<R, String> {
    ensure_model()?;

    let mut guard = MODEL_GUARD
        .lock()
        .map_err(|_| "モデルのロックが壊れています（poison）。".to_string())?;

    if guard.is_none() {
        let dir = model_directory()?;
        let m = Model::new(dir.to_string_lossy().to_string())
            .ok_or_else(|| "Vosk モデルを読み込めませんでした。".to_string())?;
        *guard = Some(m);
    }

    let model = guard.as_ref().ok_or_else(|| "モデル未取得".to_string())?;
    f(model)
}

/// モノラル i16 に平均して統合したあと、`src_rate` → 16000 にリサンプル（線形）。
fn downsample_avg_to_mono_16k(
    stereo_interleaved: &[i16],
    channels: u16,
    src_rate: u32,
) -> Vec<i16> {
    let mono: Vec<i16> = match channels.max(1) {
        1 => stereo_interleaved.to_vec(),
        2 => {
            let mut m = Vec::with_capacity(stereo_interleaved.len() / 2);
            for chunk in stereo_interleaved.chunks_exact(2) {
                let v = ((chunk[0] as i32 + chunk[1] as i32) / 2) as i16;
                m.push(v);
            }
            m
        }
        c => {
            let usize_c = usize::from(c);
            let mut m = Vec::with_capacity(stereo_interleaved.len() / usize_c);
            for chunk in stereo_interleaved.chunks_exact(usize_c) {
                let sum: i32 = chunk.iter().map(|&x| x as i32).sum();
                m.push((sum / usize_c as i32) as i16);
            }
            m
        }
    };

    if src_rate == 16_000 {
        return mono;
    }

    let ratio = src_rate as f64 / 16_000.0;
    let tgt_len = ((mono.len() as f64) / ratio).floor() as usize;
    avg_bucket_resample_to_len(&mono, tgt_len.max(1))
}

fn avg_bucket_resample_to_len(src: &[i16], tgt_len: usize) -> Vec<i16> {
    if tgt_len == 0 || src.is_empty() {
        return Vec::new();
    }
    let bucket = src.len() as f64 / tgt_len as f64;
    let mut out = Vec::with_capacity(tgt_len);
    for j in 0..tgt_len {
        let lo = ((j as f64) * bucket).floor() as usize;
        let hi = ((((j + 1) as f64) * bucket).ceil() as usize).min(src.len());
        if lo >= hi {
            out.push(0);
            continue;
        }
        let mut s: i64 = 0;
        for v in &src[lo..hi] {
            s += i64::from(*v);
        }
        out.push((s / (hi - lo) as i64) as i16);
    }
    out
}

fn pcm_from_wav(wav_bytes: &[u8]) -> Result<Vec<i16>, String> {
    let reader = Cursor::new(wav_bytes);
    let mut wav = WavReader::new(reader).map_err(|e| format!("WAV 解析エラー: {e}"))?;
    let spec = wav.spec();

    match spec.sample_format {
        SampleFormat::Int => {}
        SampleFormat::Float => {
            return Err("-float の WAV は未対応です。".into());
        }
    }

    if spec.bits_per_sample != 16 {
        return Err(format!(
            "{} bit の WAV は未対応です（16 bit PCM が必要です）。",
            spec.bits_per_sample
        ));
    }

    let v: Vec<i16> = wav
        .samples::<i16>()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;

    Ok(downsample_avg_to_mono_16k(
        &v,
        spec.channels,
        spec.sample_rate,
    ))
}

fn recognize_pcm16_mono_16k(pcm: &[i16]) -> Result<String, String> {
    with_model(|model| {
        let mut rec = Recognizer::new(model, 16_000.0)
            .ok_or_else(|| "認識器の初期化に失敗しました。".to_string())?;

        let chunk_size = 4_096_usize.max(512);
        for chunk in pcm.chunks(chunk_size) {
            let _ = rec.accept_waveform(chunk);
        }

        Ok(match rec.final_result() {
            CompleteResult::Single(one) => one.text.to_string(),
            CompleteResult::Multiple(multi) => multi
                .alternatives
                .first()
                .map(|a| a.text.to_string())
                .unwrap_or_default(),
        })
    })
}

/// Base64 WAV → 認識テキスト（空は無音または認識失敗）。
pub fn transcribe_wav_base64(audio_base64: &str) -> Result<String, String> {
    let trimmed = audio_base64.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }

    let decoded = B64_STANDARD
        .decode(trimmed.as_bytes())
        .map_err(|e| format!("音声 base64 の復号に失敗: {e}"))?;

    let pcm = pcm_from_wav(&decoded)?;
    if pcm.len() < 800 {
        // 〜50ms以下はノイズ扱いで空でもよい
        return Ok(String::new());
    }

    recognize_pcm16_mono_16k(&pcm)
}
