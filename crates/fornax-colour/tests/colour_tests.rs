use fornax_colour::{
    ChromaticAdaptationTransform, Chromaticity, ColourError, ColourFloat, ColourNode,
    ConversionGraph, Illuminant, MermaidDirection, MermaidOptions, RgbColourspaceSpec, RgbSpace,
    RouteFormat, TransferFunction, Vec3, YCbCrWeights, chromatic_adaptation, convert_as,
    delta_e_cie1976, delta_e_cie2000, describe_conversion_path, describe_conversion_path_str,
    hsl_to_rgb, hsv_to_rgb, lab_to_lchab, lab_to_xyz, lchab_to_lab, lchuv_to_luv, lms_to_xyz,
    luv_to_lchuv, luv_to_xyz, mat3_is_approx_identity, mat3_mul, mat3_mul_vec3, oklab_to_oklch,
    oklab_to_xyz, oklch_to_oklab, plan, plan_as, rgb_to_hsl, rgb_to_hsv, rgb_to_xyz, rgb_to_ycbcr,
    ucs_to_xyz, xyy_to_xyz, xyz_to_lab, xyz_to_lms, xyz_to_luv, xyz_to_oklab, xyz_to_ucs,
    xyz_to_xyy, ycbcr_to_rgb,
};

fn assert_vec3_close<T: ColourFloat>(actual: Vec3<T>, expected: Vec3<T>, tol: f64) {
    for (i, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
        let diff = (a.to_f64() - e.to_f64()).abs();
        assert!(
            diff < tol,
            "channel {i}: actual={actual:?}, expected={expected:?}, diff={diff}"
        );
    }
}

#[test]
fn all_rgb_spaces_preserve_whitepoint_and_invert_cleanly() {
    for space in RgbSpace::ALL {
        let npm = space.matrix_rgb_to_xyz::<f64>();
        let inv = space.matrix_xyz_to_rgb::<f64>();
        assert!(
            mat3_is_approx_identity(&mat3_mul(&npm, &inv), 1e-12),
            "{space} NPM * NPM^-1 is not identity"
        );
        let white = mat3_mul_vec3(&npm, [1.0, 1.0, 1.0]);
        assert_vec3_close(white, space.whitepoint::<f64>().xyz(), 1e-12);
    }
}

#[test]
fn all_cats_preserve_whitepoints_and_round_trip() -> mischief::Result<()> {
    let sample = [0.25, 0.40, 0.15];
    let d65 = Illuminant::<f64>::D65.xyz();
    let d50 = Illuminant::<f64>::D50.xyz();

    for cat in ChromaticAdaptationTransform::ALL {
        let adapted_white = chromatic_adaptation(d65, d65, d50, cat)?;
        assert_vec3_close(adapted_white, d50, 1e-12);

        let forward = chromatic_adaptation(sample, d65, d50, cat)?;
        let back = chromatic_adaptation(forward, d50, d65, cat)?;
        assert_vec3_close(back, sample, 1e-12);
    }
    Ok(())
}

#[test]
fn all_transfer_functions_round_trip() {
    let tfs = [
        TransferFunction::Linear,
        TransferFunction::Srgb,
        TransferFunction::Gamma(2.2),
        TransferFunction::AdobeRgb,
        TransferFunction::ProPhotoRgb,
        TransferFunction::Bt709,
        TransferFunction::Bt2020,
        TransferFunction::DciP3,
        TransferFunction::Pq,
        TransferFunction::Hlg,
        TransferFunction::AcesCct,
    ];

    for tf in tfs {
        for &v in &[0.0, 0.001, 0.01, 0.18, 0.5, 0.9, 1.0] {
            let encoded = tf.encode(v);
            let decoded = tf.decode(encoded);
            assert!(
                (decoded - v).abs() < 1e-9,
                "{tf}: v={v}, encoded={encoded}, decoded={decoded}"
            );
        }
    }

    // Extended domain sign-mirroring for SDR / gamma curves.
    for tf in [
        TransferFunction::Srgb,
        TransferFunction::Gamma(2.4),
        TransferFunction::AdobeRgb,
        TransferFunction::ProPhotoRgb,
        TransferFunction::Bt709,
        TransferFunction::Bt2020,
        TransferFunction::DciP3,
    ] {
        let v = -0.25;
        let back = tf.decode(tf.encode(v));
        assert!((back - v).abs() < 1e-12, "{tf}: negative round-trip failed");
    }
}

#[test]
fn golden_colour_science_reference_vectors() {
    // sRGB red [1, 0, 0] -> CIE XYZ (D65)
    let xyz_red = rgb_to_xyz([1.0, 0.0, 0.0], RgbSpace::Srgb, true);
    assert_vec3_close(xyz_red, [0.4123908, 0.2126390, 0.0193308], 1e-6);

    // sRGB white [1, 1, 1] -> CIE Lab (D65) & Oklab
    let d65 = Illuminant::<f64>::D65.xyz();
    let lab_white = xyz_to_lab(d65, d65);
    assert_vec3_close(lab_white, [100.0, 0.0, 0.0], 1e-6);

    let oklab_white = xyz_to_oklab(d65);
    assert_vec3_close(oklab_white, [1.0, 0.0, 0.0], 2e-4);

    // sRGB red -> Oklab
    let oklab_red = xyz_to_oklab(xyz_red);
    assert_vec3_close(oklab_red, [0.627955, 0.224863, 0.125846], 1e-4);

    // Sharma et al. (2005) CIEDE2000 pair 1
    let de = delta_e_cie2000([50.0, 2.6772, -79.7751], [50.0, 0.0, -82.7485]);
    assert!((de - 2.0425).abs() < 1e-4, "CIEDE2000={de}");
    assert!((delta_e_cie1976([0.0, 0.0, 0.0], [3.0, 4.0, 0.0]) - 5.0).abs() < 1e-12);
}

#[test]
fn non_rgb_models_round_trip() -> mischief::Result<()> {
    let wp_xy = Illuminant::<f64>::D65.xy();
    let wp_xyz = Illuminant::<f64>::D65.xyz();
    let xyz = [0.28, 0.35, 0.42];
    let rgb = [0.2, 0.6, 0.8];

    assert_vec3_close(xyy_to_xyz(xyz_to_xyy(xyz, wp_xy)), xyz, 1e-12);
    assert_vec3_close(ucs_to_xyz(xyz_to_ucs(xyz)), xyz, 1e-12);
    assert_vec3_close(lab_to_xyz(xyz_to_lab(xyz, wp_xyz), wp_xyz), xyz, 1e-12);
    assert_vec3_close(
        lchab_to_lab(lab_to_lchab([55.0, -12.0, 34.0])),
        [55.0, -12.0, 34.0],
        1e-12,
    );
    assert_vec3_close(luv_to_xyz(xyz_to_luv(xyz, wp_xyz), wp_xyz), xyz, 1e-12);
    assert_vec3_close(
        lchuv_to_luv(luv_to_lchuv([55.0, 18.0, -25.0])),
        [55.0, 18.0, -25.0],
        1e-12,
    );
    assert_vec3_close(oklab_to_xyz(xyz_to_oklab(xyz)), xyz, 1e-6);
    assert_vec3_close(
        oklch_to_oklab(oklab_to_oklch([0.65, 0.12, -0.07])),
        [0.65, 0.12, -0.07],
        1e-12,
    );
    assert_vec3_close(
        lms_to_xyz(
            xyz_to_lms(xyz, ChromaticAdaptationTransform::Bradford),
            ChromaticAdaptationTransform::Bradford,
        )?,
        xyz,
        1e-12,
    );
    assert_vec3_close(hsv_to_rgb(rgb_to_hsv(rgb)), rgb, 1e-12);
    assert_vec3_close(hsl_to_rgb(rgb_to_hsl(rgb)), rgb, 1e-12);
    assert_vec3_close(
        ycbcr_to_rgb(rgb_to_ycbcr(rgb, YCbCrWeights::Bt709), YCbCrWeights::Bt709),
        rgb,
        1e-12,
    );
    Ok(())
}

#[test]
fn graph_routing_and_fusion_work_across_multi_hop_routes() -> mischief::Result<()> {
    let linear_plan = plan(
        &ColourNode::LinearRgb(RgbSpace::ProPhotoRgb),
        &ColourNode::linear_srgb(),
    )?;
    assert!(linear_plan.fused_matrix().is_some());
    assert_eq!(linear_plan.fusion_groups().len(), 1);
    assert_vec3_close(linear_plan.convert([1.0, 1.0, 1.0]), [1.0, 1.0, 1.0], 1e-6);

    let routes = [
        (ColourNode::prophoto_rgb(), ColourNode::srgb()),
        (ColourNode::acescg(), ColourNode::oklch()),
        (ColourNode::dci_p3(), ColourNode::CieLchab(Illuminant::D50)),
        (ColourNode::hsv(), ColourNode::hsl()),
        (ColourNode::ycbcr(), ColourNode::lab_d65()),
    ];

    for (src, dst) in routes {
        let p = plan(&src, &dst)?;
        assert!(!p.steps().is_empty());
        let out = p.convert([0.4, 0.6, 0.2]);
        assert!(out.iter().all(|v| v.is_finite()), "{src} -> {dst}: {out:?}");
    }

    Ok(())
}

#[test]
fn route_formats_render_cleanly() -> mischief::Result<()> {
    let p = plan(&ColourNode::prophoto_rgb(), &ColourNode::srgb())?;

    let mermaid = p.format_route(RouteFormat::Mermaid);
    assert!(mermaid.starts_with("flowchart LR"));
    assert!(mermaid.contains("subgraph fused_0"));
    assert!(mermaid.contains("ProPhoto RGB"));
    assert!(mermaid.contains("sRGB"));

    let mermaid_td = p.to_mermaid_with(&MermaidOptions {
        direction: MermaidDirection::TopDown,
        show_fusion: false,
        include_fence: true,
    });
    assert!(mermaid_td.starts_with("```mermaid\nflowchart TD"));
    assert!(!mermaid_td.contains("subgraph"));
    assert!(mermaid_td.ends_with("```"));

    let unicode = p.format_route(RouteFormat::Unicode);
    assert!(unicode.contains('┌'));
    assert!(unicode.contains('▼'));
    assert!(unicode.contains("[fused "));

    let ascii = p.format_route(RouteFormat::Ascii);
    assert!(ascii.contains('+'));
    assert!(ascii.contains('v'));

    let short = p.format_route(RouteFormat::Short);
    assert!(short.contains("--["));

    let detailed = p.format_route(RouteFormat::Detailed);
    assert!(detailed.contains("Fused group #1"));

    let dot = p.format_route(RouteFormat::Dot);
    assert!(dot.starts_with("digraph conversion_route"));
    assert!(dot.contains("cluster_fused_0"));

    // Identity route
    let id_plan = plan(&ColourNode::srgb(), &ColourNode::srgb())?;
    assert!(id_plan.is_identity());
    assert!(
        id_plan
            .format_route(RouteFormat::Short)
            .contains("identity")
    );
    assert!(id_plan.format_route(RouteFormat::Mermaid).contains("n0"));

    // Whole graph export & string convenience API
    let graph = ConversionGraph::<f64>::new();
    assert!(graph.to_mermaid().starts_with("flowchart LR"));
    assert!(
        graph
            .to_dot()
            .starts_with("digraph colour_conversion_graph")
    );

    let via_str = describe_conversion_path(
        &ColourNode::acescg(),
        &ColourNode::oklab(),
        RouteFormat::Short,
    )?;
    let via_parse = describe_conversion_path_str("ACEScg", "Oklab", RouteFormat::Short)?;
    assert_eq!(via_str, via_parse);

    Ok(())
}

#[test]
fn custom_registration_and_error_cases() -> mischief::Result<()> {
    let mut graph = ConversionGraph::<f64>::new();
    let spec = RgbColourspaceSpec::new(
        "StudioRGB",
        [
            Chromaticity::new(0.64, 0.33)?,
            Chromaticity::new(0.30, 0.60)?,
            Chromaticity::new(0.15, 0.06)?,
        ],
        Illuminant::D65,
        TransferFunction::Gamma(2.2),
    )?;
    let (_lin, enc) = graph.register_rgb_space(spec)?;
    let out = graph.convert([1.0, 1.0, 1.0], &enc, &ColourNode::lab_d65())?;
    assert_vec3_close(out, [100.0, 0.0, 0.0], 1e-4);

    let isolated = ColourNode::custom("Isolated");
    let err = graph.plan(&isolated, &ColourNode::srgb()).unwrap_err();
    assert!(matches!(err, ColourError::NoConversionPath { .. }));

    let unknown: Result<ColourNode, _> = "NotAColorSpace".parse();
    assert!(matches!(unknown, Err(ColourError::UnknownNode(_))));

    Ok(())
}

#[test]
fn generic_f32_and_f64_graphs_agree_end_to_end() -> mischief::Result<()> {
    let p32 = plan_as::<f32>(&ColourNode::prophoto_rgb(), &ColourNode::oklch())?;
    let p64 = plan_as::<f64>(&ColourNode::prophoto_rgb(), &ColourNode::oklch())?;

    let out32 = p32.convert([0.4_f32, 0.6, 0.2]);
    let out64 = p64.convert([0.4_f64, 0.6, 0.2]);
    for i in 0..3 {
        assert!(
            (f64::from(out32[i]) - out64[i]).abs() < 1e-4,
            "channel {i}: f32={} vs f64={}",
            out32[i],
            out64[i]
        );
    }

    let lab32 = convert_as::<f32>(
        [1.0_f32, 1.0, 1.0],
        &ColourNode::srgb(),
        &ColourNode::lab_d65(),
    )?;
    assert_vec3_close(lab32, [100.0_f32, 0.0, 0.0], 1e-3);

    let mut slice32 = [0.25_f32, 0.5, 0.75, 1.0, 0.0, 0.0];
    p32.convert_slice(&mut slice32)?;
    assert!(slice32.iter().all(|v| v.is_finite()));

    assert_eq!(
        p32.format_route(RouteFormat::Short),
        p64.format_route(RouteFormat::Short)
    );
    Ok(())
}

#[test]
fn slice_conversion_and_length_validation() -> mischief::Result<()> {
    let p = plan(&ColourNode::srgb(), &ColourNode::linear_srgb())?;
    let mut f64_buf = [0.0, 0.5, 1.0, 1.0, 0.5, 0.0];
    p.convert_slice(&mut f64_buf)?;
    assert!((f64_buf[1] - TransferFunction::Srgb.decode(0.5)).abs() < 1e-12);

    let mut f32_buf = [0.0_f32, 0.5, 1.0];
    p.convert_slice_f32(&mut f32_buf)?;
    assert!((f64::from(f32_buf[1]) - TransferFunction::Srgb.decode(0.5)).abs() < 1e-6);

    let bad = p.convert_slice_f32(&mut [1.0, 2.0]).unwrap_err();
    assert_eq!(bad, ColourError::InvalidSliceLength { len: 2 });

    Ok(())
}

#[cfg(feature = "image")]
#[test]
fn rgb_image_conversion_works() -> mischief::Result<()> {
    use fornax_core::RgbImage;

    let p32 = plan_as::<f32>(&ColourNode::srgb(), &ColourNode::linear_srgb())?;
    let mut img32 = RgbImage::<f32>::from_raw(2, 1, vec![0.5, 0.5, 0.5, 1.0, 0.0, 0.0]).unwrap();
    p32.convert_rgb_image(&mut img32);
    let expected32 = TransferFunction::Srgb.decode(0.5_f32);
    assert!((img32.as_raw()[0] - expected32).abs() < 1e-6);
    assert!((img32.as_raw()[3] - 1.0).abs() < 1e-6);

    let p64 = plan(&ColourNode::srgb(), &ColourNode::linear_srgb())?;
    let mut img64 = RgbImage::<f64>::from_raw(1, 1, vec![0.5, 0.5, 0.5]).unwrap();
    p64.convert_rgb_image(&mut img64);
    let expected64 = TransferFunction::Srgb.decode(0.5_f64);
    assert!((img64.as_raw()[0] - expected64).abs() < 1e-12);
    Ok(())
}
