#!/usr/bin/env python3
"""Патч vendor/gpui-pre-windows: HLSL шейдеры встраиваются в бинарник,
компилируются в рантайме из памяти (D3DCompile) вместо чтения файла по
пути сборочной машины (env!("CARGO_MANIFEST_DIR") → canonicalize → os error 3
на машине пользователя). Патч применяется к vendor-копии крейта 0.3.12."""
import sys

P = "/home/z/my-project/download/AuraArc/vendor/gpui-pre-windows/src/directx_renderer.rs"
s = open(P, encoding="utf-8").read()

# 1) Импорт: D3DCompile вместо D3DCompileFromFile; HSTRING больше не нужен
old_import = """            Fxc::{D3DCOMPILE_DEBUG, D3DCOMPILE_SKIP_OPTIMIZATION, D3DCompileFromFile},
            ID3DBlob,
        },
        core::{HSTRING, PCSTR},
    };"""
new_import = """            Fxc::{D3DCOMPILE_DEBUG, D3DCOMPILE_SKIP_OPTIMIZATION, D3DCompile},
            ID3DBlob,
        },
        core::PCSTR,
    };"""
assert old_import in s, "import block not found"
s = s.replace(old_import, new_import)

# 2) Тело build_shader_blob: из памяти вместо файла
old_body = """            let mut compile_blob = None;
            let mut error_blob = None;
            let shader_path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("src/shaders.hlsl")
                .canonicalize()?;

            let entry_point = PCSTR::from_raw(entry.as_ptr());
            let target_cstr = PCSTR::from_raw(target.as_ptr());

            // really dirty trick because winapi bindings are unhappy otherwise
            let include_handler = &std::mem::transmute::<usize, ID3DInclude>(
                D3D_COMPILE_STANDARD_FILE_INCLUDE as usize,
            );

            let ret = D3DCompileFromFile(
                &HSTRING::from(shader_path.to_str().unwrap()),
                None,
                include_handler,
                entry_point,
                target_cstr,
                D3DCOMPILE_DEBUG | D3DCOMPILE_SKIP_OPTIMIZATION,
                0,
                &mut compile_blob,
                Some(&mut error_blob),
            );"""
new_body = """            // ПАТЧ AuraArc: HLSL встраивается в бинарник (include_str!),
            // директива #include "alpha_correction.hlsl" разворачивается в
            // памяти. В оригинале путь брался из env!("CARGO_MANIFEST_DIR") и
            // .canonicalize() падал в рантайме с os error 3: путь сборочной
            // машины не существует на машине пользователя.
            let shader_source = include_str!("shaders.hlsl").replacen(
                "#include \\"alpha_correction.hlsl\\"",
                include_str!("alpha_correction.hlsl"),
                1,
            );
            const SHADER_NAME: &[u8] = b"shaders.hlsl\\0";

            let mut compile_blob = None;
            let mut error_blob = None;

            let entry_point = PCSTR::from_raw(entry.as_ptr());
            let target_cstr = PCSTR::from_raw(target.as_ptr());

            // really dirty trick because winapi bindings are unhappy otherwise
            // (включения уже развёрнуты — обработчик не будет вызван)
            let include_handler = &std::mem::transmute::<usize, ID3DInclude>(
                D3D_COMPILE_STANDARD_FILE_INCLUDE as usize,
            );

            let ret = D3DCompile(
                shader_source.as_ptr() as *const core::ffi::c_void,
                shader_source.len(),
                PCSTR::from_raw(SHADER_NAME.as_ptr()),
                None,
                include_handler,
                entry_point,
                target_cstr,
                D3DCOMPILE_DEBUG | D3DCOMPILE_SKIP_OPTIMIZATION,
                0,
                &mut compile_blob,
                Some(&mut error_blob),
            );"""
assert old_body in s, "shader body not found"
s = s.replace(old_body, new_body)

open(P, "w", encoding="utf-8").write(s)
print("PATCHED OK")
