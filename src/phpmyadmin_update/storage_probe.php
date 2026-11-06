<?php
// Fixed read-only probe. Input and server errors must never be echoed or logged.
ini_set('display_errors', '0');
ini_set('log_errors', '0');
error_reporting(E_ALL);
set_error_handler(static function () { throw new RuntimeException('probe failure'); });
$reply = ['ok' => false, 'php_version' => PHP_VERSION, 'version' => null,
    'skip_name_resolve' => null, 'tables' => [], 'table_error_codes' => [], 'wrong_server' => false];
try {
    $input = stream_get_contents(STDIN, 65537);
    if (strlen($input) > 65536) { throw new RuntimeException('input limit'); }
    $r = json_decode($input, true, 32, JSON_THROW_ON_ERROR);
    if (!in_array($r['host'], ['127.0.0.1', '::1'], true)
        || !is_int($r['port']) || $r['port'] < 1 || $r['port'] > 65535
        || !is_array($r['tables']) || count($r['tables']) > 128
        || !is_string($r['user']) || !is_string($r['data_dir']) || $r['data_dir'] === '') {
        throw new RuntimeException('invalid input');
    }
    mysqli_report(MYSQLI_REPORT_ERROR | MYSQLI_REPORT_STRICT);
    $db = mysqli_init();
    $db->options(MYSQLI_OPT_CONNECT_TIMEOUT, 5);
    $db->options(MYSQLI_OPT_READ_TIMEOUT, 5);
    $db->options(MYSQLI_OPT_LOCAL_INFILE, false);
    $db->real_connect($r['host'], $r['user'], $r['password'], null, $r['port'], null, 0);
    // Another local server on the same address (a second MariaDB/MySQL)
    // must not stand in for this install: check, on this same connection and
    // before reading any table, that it reports this install's data folder
    // and port for the requested account (same check as storage_create.php).
    $identity = $db->query('SELECT CURRENT_USER(), @@datadir, @@port, VERSION()');
    $who = $identity->fetch_row();
    $identity->free();
    $path = static function ($p) { return strtolower(rtrim(str_replace('\\', '/', $p), '/')); };
    $at = strrpos((string) $who[0], '@');
    if ($at === false || substr($who[0], 0, $at) !== $r['user'] || $path($who[1]) !== $path($r['data_dir'])
        || (int) $who[2] !== $r['port']) {
        $reply['wrong_server'] = true;
        throw new RuntimeException('server identity differs');
    }
    $meta =$db->query('SELECT VERSION(), @@skip_name_resolve');
    $row = $meta->fetch_row();
    $meta->free();
    $quote = static function ($name) {
        if (!is_string($name) || $name === '' || preg_match('/[\x00-\x1f\x7f]/', $name)) {
            throw new RuntimeException('invalid identifier');
        }
        return '`' . str_replace('`', '``', $name) . '`';
    };
    foreach ($r['tables'] as $table) {
        try {
            // LIMIT 0 checks SELECT privilege without fetching stored contents.
            $result = $db->query('SELECT 1 FROM ' . $quote($r['database']) . '.' . $quote($table) . ' LIMIT 0');
            $result->free();
            $reply['tables'][] = 'ok';
            $reply['table_error_codes'][] = null;
        } catch (mysqli_sql_exception $e) {
            $reply['tables'][] = $e->getCode() === 1146 ? 'missing' : 'denied';
            $reply['table_error_codes'][] = (int) $e->getCode();
        }
    }
    $db->close();
    $reply['version'] = (string) $row[0];
    $reply['skip_name_resolve'] = (bool) $row[1];
    $reply['ok'] = true;
} catch (Throwable $e) {
    // Intentionally omit exception messages, connection details and SQL.
    $reply['tables'] = [];
    $reply['table_error_codes'] = [];
}
echo json_encode($reply, JSON_THROW_ON_ERROR);
