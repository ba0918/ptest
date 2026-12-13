use super::*;

#[test]
fn coverage_with_the_opcache_settings_of_the_user_set_against_it_still_reaches_and_leaves_the_cache_of_the_user_alone()
 {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            "#[Test] function a(): void { require __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n",
        );
    let ini = project.logs.path().join("ini");
    let user_cache = project.logs.path().join("user-cache");
    fs::create_dir_all(&ini).expect("作れる");
    fs::create_dir_all(&user_cache).expect("作れる");
    let blacklist = project.logs.path().join("blacklist.txt");
    fs::write(
        &blacklist,
        format!("{}/*\n", project.root().join("src").display()),
    )
    .expect("書ける");
    let preload = project.logs.path().join("preload.php");
    fs::write(&preload, "<?php\nthrow new Exception('preload');\n").expect("書ける");
    fs::write(
        ini.join("zz-hostile.ini"),
        format!(
            "opcache.enable=0\nopcache.validate_timestamps=0\nopcache.file_cache_only=1\n\
             opcache.file_cache={}\nopcache.restrict_api=/nowhere\nopcache.blacklist_filename={}\n\
             opcache.preload={}\nopcache.jit=tracing\nopcache.jit_buffer_size=16M\nopcache.save_comments=0\n\
             opcache.memory_consumption=16\nopcache.max_accelerated_files=200\nopcache.record_warnings=0\n\
             opcache.max_file_size=10\nopcache.revalidate_freq=60\nopcache.file_update_protection=60\n",
            user_cache.display(),
            blacklist.display(),
            preload.display()
        ),
    )
    .expect("書ける");
    let scan = format!(":{}", ini.display());

    let run = project.run(&["--coverage"], &[("PHP_INI_SCAN_DIR", &scan)]);

    run.assert_passed(1);
    assert_eq!(run.covered("T\\A\\a"), vec![place("src/twice.php", 4)]);
    assert_eq!(
        fs::read_dir(&user_cache).expect("読める").count(),
        0,
        "利用者のキャッシュの置き場に書かれた"
    );
}

#[test]
fn old_file_that_a_test_rewrites_and_includes_again_runs_its_new_content_whatever_the_user_sets_for_revalidation()
 {
    let project = Project::new()
        .file("var/v.php", "<?php\nreturn 1;\n")
        .tests(
            "A",
            "#[Test] function rewrites_an_old_file(): void {\n\
             $file = dirname(__DIR__) . '/var/v.php';\n\
             $a = include $file;\n\
             file_put_contents($file, \"<?php\\nreturn 2;\\n\");\n\
             $b = include $file;\n\
             assert_eq([1, 2], [$a, $b]);\n\
             }\n",
        );
    for ini in [
        "opcache.validate_timestamps=0\n",
        "opcache.revalidate_freq=60\n",
    ] {
        fs::write(project.root().join("var/v.php"), "<?php\nreturn 1;\n").expect("書ける");
        age(&project, &["var/v.php"], 3600);

        let run = run_with_user_ini(&project, &["--coverage"], ini);

        assert_eq!(run.code, Some(0), "{ini}{}{}", run.stdout, run.stderr);
    }
}

#[test]
fn doc_comments_of_the_test_file_are_kept_with_coverage_when_the_user_drops_them() {
    let project = Project::new().tests(
        "A",
        "/** 説明 */\nfunction documented(): void {}\n\
         #[Test] function reads(): void { assert_eq('/** 説明 */', (new \\ReflectionFunction('T\\A\\documented'))->getDocComment()); }\n",
    );

    // 書いた直後のファイルは、ワーカーの OPcache がキャッシュに入れないので古くする
    age(&project, &["tests/A.php"], 3600);

    let plain = run_with_user_ini(&project, &[], "opcache.save_comments=0\n");
    let covered = run_with_user_ini(&project, &["--coverage"], "opcache.save_comments=0\n");

    plain.assert_passed(1);
    covered.assert_passed(1);
}

#[test]
fn php_whose_user_settings_enable_opcache_and_its_file_override_for_the_cli_is_an_extension_error()
{
    let project = Project::new()
        .file("var/locked.php", "<?php\nreturn 1;\n")
        .tests(
            "A",
            "#[Test] function unreadable(): void {\n\
             $file = dirname(__DIR__) . '/var/locked.php';\n\
             include $file;\n\
             chmod($file, 0);\n\
             try {\n\
                 assert_false(is_readable($file));\n\
             } finally {\n\
                 chmod($file, 0644);\n\
             }\n\
             }\n",
        );
    age(&project, &["var/locked.php"], 3600);
    log_php_arguments(&project);

    let ini = "opcache.enable_cli=1\nopcache.enable_file_override=1\n";
    let plain = run_with_user_ini(&project, &[], "opcache.enable_file_override=1\n");
    let covered = run_with_user_ini(&project, &["--coverage"], ini);

    plain.assert_passed(1);
    assert_extension_error(&covered, "opcache.enable_cli");
    assert_no_opcache_setting_added(&project);
}

#[test]
fn opcache_settings_of_the_user_that_make_php_write_logs_and_opcodes_leave_stderr_as_without_coverage()
 {
    let project = Project::new()
        .file("src/twice.php", TWICE)
        .tests(
            "A",
            "#[Test] function a(): void { require __DIR__ . '/../src/twice.php'; assert_eq(4, \\twice(2)); }\n\
             #[Test, Isolated] function b(): void { require __DIR__ . '/../src/twice.php'; assert_eq(6, \\twice(3)); }\n",
        );
    let ini = project.logs.path().join("ini");
    fs::create_dir_all(&ini).expect("作れる");
    fs::write(
        ini.join("zz-verbose.ini"),
        "opcache.log_verbosity_level=4\nopcache.opt_debug_level=0x30000\n",
    )
    .expect("書ける");
    let scan = format!(":{}", ini.display());

    let plain = project.run(&[], &[("PHP_INI_SCAN_DIR", &scan)]);
    let covered = project.run(&["--coverage"], &[("PHP_INI_SCAN_DIR", &scan)]);

    plain.assert_passed(2);
    covered.assert_passed(2);
    assert_eq!(plain.stderr, covered.stderr);
    assert_eq!(covered.covered("T\\A\\b"), vec![place("src/twice.php", 4)]);
}
