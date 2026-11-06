<?php
ini_set('display_errors', '0');
ini_set('log_errors', '0');
set_error_handler(static function () { throw new RuntimeException('probe failed'); });
$reply = 'failed';
try {
    $input = stream_get_contents(STDIN, 1048577);
    if (strlen($input) > 1048576) { throw new RuntimeException('limit'); }
    $r = json_decode($input, true, 32, JSON_THROW_ON_ERROR);
    if (!in_array($r['host'], ['127.0.0.1', '::1'], true) || !is_int($r['port']) || $r['port'] < 1 || $r['port'] > 65535 || count($r['statements']) > 128
        || !is_string($r['data_dir']) || $r['data_dir'] === '') { throw new RuntimeException('input'); }
    mysqli_report(MYSQLI_REPORT_ERROR | MYSQLI_REPORT_STRICT);
    $db = mysqli_init();
    $db->options(MYSQLI_OPT_CONNECT_TIMEOUT, 5);
    $db->options(MYSQLI_OPT_READ_TIMEOUT, 5);
    $db->options(MYSQLI_OPT_LOCAL_INFILE, false);
    $db->real_connect($r['host'], 'root', $r['password'], null, $r['port'], null, 0);
    // Another local server on the same address (a second MariaDB/MySQL)
    // must never receive these CREATEs: check, on this same connection,
    // that it is this install's server before the first statement.
    $meta = $db->query('SELECT CURRENT_USER(), @@datadir, @@port, VERSION()')->fetch_row();
    $path = static function ($p) { return strtolower(rtrim(str_replace('\\', '/', $p), '/')); };
    if (substr($meta[0], 0, 5) !== 'root@' || $path($meta[1]) !== $path($r['data_dir'])
        || (int) $meta[2] !== $r['port']) {
        $reply = 'wrong_server';
        throw new RuntimeException('server identity differs');
    }
    foreach ($r['statements'] as $sql) {
        if (!is_string($sql) || !preg_match('/\ACREATE TABLE IF NOT EXISTS `/D', $sql)) { throw new RuntimeException('statement'); }
        // query(), never multi_query(): each item is one pinned CREATE only.
        $db->query($sql);
    }
    $db->close();
    $reply = 'ok';
} catch (Throwable $e) {}
echo $reply;
