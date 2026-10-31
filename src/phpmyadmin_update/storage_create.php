<?php
ini_set('display_errors', '0');
ini_set('log_errors', '0');
set_error_handler(static function () { throw new RuntimeException('probe failed'); });
try {
    $input = stream_get_contents(STDIN, 1048577);
    if (strlen($input) > 1048576) { throw new RuntimeException('limit'); }
    $r = json_decode($input, true, 32, JSON_THROW_ON_ERROR);
    if (!in_array($r['host'], ['127.0.0.1', '::1'], true) || !is_int($r['port']) || $r['port'] < 1 || $r['port'] > 65535 || count($r['statements']) > 128) { throw new RuntimeException('input'); }
    mysqli_report(MYSQLI_REPORT_ERROR | MYSQLI_REPORT_STRICT);
    $db = mysqli_init();
    $db->options(MYSQLI_OPT_CONNECT_TIMEOUT, 5);
    $db->options(MYSQLI_OPT_READ_TIMEOUT, 5);
    $db->options(MYSQLI_OPT_LOCAL_INFILE, false);
    $db->real_connect($r['host'], 'root', $r['password'], null, $r['port'], null, 0);
    foreach ($r['statements'] as $sql) {
        if (!is_string($sql) || !preg_match('/\ACREATE TABLE IF NOT EXISTS `/D', $sql)) { throw new RuntimeException('statement'); }
        // query(), never multi_query(): each item is one pinned CREATE only.
        $db->query($sql);
    }
    $db->close();
    echo 'ok';
} catch (Throwable $e) { echo 'failed'; }
