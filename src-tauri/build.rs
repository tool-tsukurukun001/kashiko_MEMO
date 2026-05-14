//! Windows (MSVC x64) で `vosk-sys` が参照する `libvosk.lib` / `libvosk.dll` が
//! クレートに含まれないため、ビルド時に公式プリビルトを `vendored/` に展開してリンクします。
//! 参照: https://github.com/alphacep/vosk-api/releases

use std::{
    env, fs,
    io::{copy, Read},
    path::{Path, PathBuf},
};

const VOSK_WIN_ZIP_URL: &str =
    "https://github.com/alphacep/vosk-api/releases/download/v0.3.45/vosk-win64-0.3.45.zip";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let target = env::var("TARGET").unwrap_or_default();
    if target == "x86_64-pc-windows-msvc" {
        let bundle = ensure_vosk_windows_prebuilt().unwrap_or_else(|e| {
            panic!(
                "{e}\n\
                 \n\
                 手動対応: {url} から zip を取得し、\n\
                 展開フォルダ内の libvosk.lib・上記 MinGW ランタイム付きの *.dll を次に置いて再ビルド:\n\
                 {dir}\n",
                url = VOSK_WIN_ZIP_URL,
                dir = bundle_dir().display(),
            );
        });
        println!("cargo:rustc-link-search=native={}", bundle.display());
        copy_vosk_runtime_dlls_to_output(&bundle);
    } else if target.contains("windows") && !target.ends_with("-msvc") {
        println!(
            "cargo:warning=かしこメモ: vosk の自動入手は MSVC (x86_64-pc-windows-msvc) のみです。TARGET={}",
            target
        );
    }

    tauri_build::build();
}

fn manifest_dir() -> PathBuf {
    PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"))
}

fn bundle_dir() -> PathBuf {
    manifest_dir().join("vendored/vosk-win64-0.3.45-msvc-x64")
}

/// 公式 `vosk-win64` は **MinGW 製の libvosk.dll** のため、同梱のランタイム DLL が無いと
/// 別フォルダの同名 DLL を拾ったり解決に失敗し、`STATUS_ENTRYPOINT_NOT_FOUND (0xc0000139)` になる。
const VOSK_WIN_RUNTIME_DLLS: &[&str] = &[
    "libvosk.dll",
    "libgcc_s_seh-1.dll",
    "libstdc++-6.dll",
    "libwinpthread-1.dll",
];

fn vosk_vendored_bundle_complete(bundle: &Path) -> bool {
    if !bundle.join("libvosk.lib").is_file() {
        return false;
    }
    VOSK_WIN_RUNTIME_DLLS
        .iter()
        .all(|d| bundle.join(d).is_file())
}

fn ensure_vosk_windows_prebuilt() -> Result<PathBuf, String> {
    let bundle = bundle_dir();

    if vosk_vendored_bundle_complete(&bundle) {
        return Ok(bundle);
    }

    if bundle.exists() {
        fs::remove_dir_all(&bundle)
            .map_err(|e| format!("不完全な VOSK bundle を削除できません: {e}"))?;
    }

    fs::create_dir_all(&bundle).map_err(|e| format!("vendored 作成失敗: {e}"))?;

    fs::create_dir_all(manifest_dir().join("vendored")).map_err(|e| e.to_string())?;
    let tmp_zip = manifest_dir().join("vendored/.vosk-win64.download.zip.tmp");
    if tmp_zip.exists() {
        let _ = fs::remove_file(&tmp_zip);
    }

    download_vosk_zip(&tmp_zip)?;

    let tmp_extract = manifest_dir().join("vendored/_vosk_zip_extract_tmp");
    let _ = fs::remove_dir_all(&tmp_extract);
    fs::create_dir_all(&tmp_extract).map_err(|e| e.to_string())?;

    unzip_file(&tmp_zip, &tmp_extract)?;

    let found_lib = find_file_recursively(&tmp_extract, "libvosk.lib").ok_or_else(|| {
        let _ = fs::remove_dir_all(&tmp_extract);
        let _ = fs::remove_file(&tmp_zip);
        "ZIP を展開しましたが libvosk.lib が見つかりません（配布ZIPの構成が変わった可能性があります）。"
            .to_string()
    })?;

    let src_dir = found_lib
        .parent()
        .ok_or_else(|| "libvosk.lib の親フォルダを取得できません".to_string())?;

    if !src_dir.join("libvosk.lib").is_file() || !src_dir.join("libvosk.dll").is_file() {
        let _ = fs::remove_dir_all(&tmp_extract);
        let _ = fs::remove_file(&tmp_zip);
        return Err("展開済みフォルダに libvosk.lib が無いか libvosk.dll がありません。".into());
    }

    fs::copy(
        src_dir.join("libvosk.lib"),
        bundle.join("libvosk.lib"),
    )
    .map_err(|e| format!("libvosk.lib を vendored にコピーできません: {e}"))?;
    fs::copy(
        src_dir.join("libvosk.dll"),
        bundle.join("libvosk.dll"),
    )
    .map_err(|e| format!("libvosk.dll を vendored にコピーできません: {e}"))?;

    copy_extra_dlls_skip_libvosk(src_dir, &bundle)?;

    let _ = fs::remove_dir_all(&tmp_extract);
    let _ = fs::remove_file(&tmp_zip);

    Ok(bundle)
}

/// `libvosk.dll` は直前でコピー済み。同梱されている他 DLL のみ追加する。
fn copy_extra_dlls_skip_libvosk(src_dir: &Path, bundle: &Path) -> Result<(), String> {
    for entry in fs::read_dir(src_dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        if p.extension().and_then(|e| e.to_str()) != Some("dll") {
            continue;
        }
        let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if fname == "libvosk.dll" {
            continue;
        }
        fs::copy(&p, bundle.join(fname)).map_err(|e| format!("{fname} のコピー失敗: {e}"))?;
    }
    Ok(())
}

fn unzip_file(zip_path: &Path, out_dir: &Path) -> Result<(), String> {
    let f = fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(f).map_err(|e| format!("ZIP 読込: {e}"))?;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| e.to_string())?;
        let enclosed = match file.enclosed_name() {
            Some(p) => p.to_owned(),
            None => continue,
        };
        let dest = out_dir.join(&enclosed);
        dest
            .parent()
            .map(fs::create_dir_all)
            .transpose()
            .map_err(|e| e.to_string())?;
        if (*file.name()).ends_with('/') {
            fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
            continue;
        }
        let mut outfile = fs::File::create(&dest).map_err(|e| e.to_string())?;
        copy(&mut file, &mut outfile).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn find_file_recursively(dir: &Path, file_name: &str) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let rd = fs::read_dir(&d).ok()?;
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.is_file()
                && p.file_name().and_then(|n| n.to_str()) == Some(file_name)
            {
                return Some(p);
            }
        }
    }
    None
}

fn download_vosk_zip(dest: &Path) -> Result<(), String> {
    let bytes = agent_get(VOSK_WIN_ZIP_URL)?;
    fs::write(dest, &bytes).map_err(|e| format!("ZIP 保存失敗: {e}"))
}

/// エージェント環境でも動くように、まず ureq で取得しダメなら curl.exe を試す。
fn agent_get(url: &str) -> Result<Vec<u8>, String> {
    ureq_run(url).or_else(|e_ureq| curl_run(url).map_err(move |e_curl| {
        format!(
            "VOSK をダウンロードできませんでした。\n- ureq: {e_ureq}\n- curl: {e_curl}\nネットワーク・証明書を確認してください。"
        )
    }))
}

fn ureq_run(url: &str) -> Result<Vec<u8>, String> {
    let resp = ureq::get(url)
        .timeout(std::time::Duration::from_secs(300))
        .call()
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    if status >= 400 {
        return Err(format!("HTTP status {status}"));
    }

    let max = 200_000_000_usize;
    let mut rd = resp.into_reader().take(max as u64);
    let mut buf = Vec::new();
    rd.read_to_end(&mut buf)
        .map_err(|e| format!("読込中断: {e}"))?;

    Ok(buf)
}

fn curl_run(url: &str) -> Result<Vec<u8>, String> {
    let out = tempfile_path()?;

    let st = std::process::Command::new("curl")
        .args([
            "-fL",
            "--connect-timeout",
            "30",
            "--retry",
            "3",
            "-o",
        ])
        .arg(&out)
        .arg(url)
        .status()
        .map_err(|e| e.to_string())?;
    if !st.success() {
        let _ = fs::remove_file(&out);
        return Err(format!("終了コード: {st:?}"));
    }
    let b = fs::read(&out).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&out);
    Ok(b)
}

fn tempfile_path() -> Result<PathBuf, String> {
    let base = manifest_dir().join("vendored");
    fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    Ok(base.join(format!(
        ".curl-out-{}.bin",
        std::process::id()
    )))
}

/// `CARGO_TARGET_DIR` が無いときは Cargo.toml 直下の `target` を前提にする。
fn target_profile_out_dir() -> PathBuf {
    let profile = env::var("PROFILE").unwrap_or_else(|_| "debug".into());
    env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest_dir().join("target"))
        .join(&profile)
}

/// `tauri-app.exe` と並ぶ場所へ VOSK 関連 DLL を置かないと `STATUS_DLL_NOT_FOUND (0xc0000135)` になる。
fn copy_vosk_runtime_dlls_to_output(bundle: &Path) {
    let dest_dir = target_profile_out_dir();
    let _ = fs::create_dir_all(&dest_dir);

    if !dest_dir.is_dir() {
        println!(
            "cargo:warning=かしこメモ: 出力フォルダ {:?} が無いため VOSK DLL をコピーできません。",
            dest_dir
        );
        return;
    }

    let mut n = 0_u32;
    let entries = match fs::read_dir(bundle) {
        Ok(e) => e,
        Err(e) => {
            println!("cargo:warning=vendored フォルダを読めません: {e}");
            return;
        }
    };

    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("dll") {
            let Some(name) = p.file_name() else {
                continue;
            };
            match fs::copy(&p, dest_dir.join(name)) {
                Ok(_) => {
                    n += 1;
                }
                Err(e) => {
                    println!(
                        "cargo:warning={} → {:?}: {e}",
                        name.to_string_lossy(),
                        dest_dir.join(name)
                    );
                }
            }
        }
    }

    if n == 0 {
        println!(
            "cargo:warning=vendored ({}) に DLL が無いため実行時読み込みに失敗する可能性があります。",
            bundle.display()
        );
    }
}
