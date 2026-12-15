//! The isolated Hi-Z raster shaders must translate for all supported backends.

#[test]
fn hiz_raster_entries_translate_on_all_backends() {
    for (name, source) in [
        ("copy", include_str!("../src/gfx/hiz_copy.wgsl")),
        ("reduce", include_str!("../src/gfx/hiz_reduce.wgsl")),
    ] {
        let module = naga::front::wgsl::parse_str(source)
            .unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(source)));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_eq!(module.entry_points.len(), 2);
        for entry in &module.entry_points {
            let stage = entry.stage;
            let entry_name = entry.name.clone();
            let spv = naga::back::spv::write_vec(
                &module,
                &info,
                &Default::default(),
                Some(&naga::back::spv::PipelineOptions {
                    shader_stage: stage,
                    entry_point: entry_name.clone(),
                }),
            )
            .unwrap_or_else(|e| panic!("{name} {entry_name} SPIR-V: {e}"));
            assert!(!spv.is_empty());

            let mut hlsl = String::new();
            naga::back::hlsl::Writer::new(
                &mut hlsl,
                &Default::default(),
                &naga::back::hlsl::PipelineOptions {
                    entry_point: Some((stage, entry_name.clone())),
                },
            )
            .write(&module, &info, None)
            .unwrap_or_else(|e| panic!("{name} {entry_name} HLSL: {e}"));
            assert!(!hlsl.is_empty());

            let (msl, translated) = naga::back::msl::write_string(
                &module,
                &info,
                &naga::back::msl::Options {
                    fake_missing_bindings: true,
                    ..Default::default()
                },
                &naga::back::msl::PipelineOptions {
                    entry_point: Some((stage, entry_name.clone())),
                    ..Default::default()
                },
            )
            .unwrap_or_else(|e| panic!("{name} {entry_name} MSL: {e}"));
            assert!(!msl.is_empty());
            assert!(translated.entry_point_names.iter().all(Result::is_ok));

            for version in [
                naga::back::glsl::Version::new_gles(300),
                naga::back::glsl::Version::Desktop(330),
            ] {
                let mut glsl = String::new();
                let version_name = format!("{version:?}");
                naga::back::glsl::Writer::new(
                    &mut glsl,
                    &module,
                    &info,
                    &naga::back::glsl::Options {
                        version,
                        ..Default::default()
                    },
                    &naga::back::glsl::PipelineOptions {
                        shader_stage: stage,
                        entry_point: entry_name.clone(),
                        multiview: None,
                    },
                    Default::default(),
                )
                .and_then(|mut writer| writer.write())
                .unwrap_or_else(|e| panic!("{name} {entry_name} GLSL {version_name}: {e}"));
                assert!(!glsl.is_empty());
                assert!(!glsl.contains("sampler2DShadow"));
            }
        }
    }
}
