<?php
// Fixed, explicitly authorized repair protocol. Credentials only arrive on stdin.
ini_set('display_errors', '0');
ini_set('log_errors', '0');
error_reporting(E_ALL);
set_error_handler(static function () { throw new RuntimeException('repair failure'); });
$reply = ['state' => 'refused', 'error_code' => null];
try {
    $input = stream_get_contents(STDIN, 65537);
    if (strlen($input) > 65536) { throw new RuntimeException('input limit'); }
    $r = json_decode($input, true, 32, JSON_THROW_ON_ERROR);
    if (!in_array($r['host'], ['127.0.0.1', '::1'], true)
        || !is_int($r['port']) || $r['port'] < 1 || $r['port'] > 65535
        || !in_array($r['action'], ['grant', 'shutdown', 'health'], true)) {
        throw new RuntimeException('invalid request');
    }
    mysqli_report(MYSQLI_REPORT_ERROR | MYSQLI_REPORT_STRICT);
    $connect = static function ($user, $password) use ($r) {
        $db = mysqli_init();
        $db->options(MYSQLI_OPT_CONNECT_TIMEOUT, 5);
        $db->options(MYSQLI_OPT_READ_TIMEOUT, 15);
        $db->options(MYSQLI_OPT_LOCAL_INFILE, false);
        $db->real_connect($r['host'], $user, $password, null, $r['port'], null, 0);
        return $db;
    };
    try { $root = $connect('root', $r['root_password']); }
    catch (mysqli_sql_exception $e) {
        $reply['state'] = 'connect_failed';
        throw $e;
    }
    $meta = $root->query('SELECT CURRENT_USER(), @@datadir, @@port, VERSION()')->fetch_row();
    $path = static function ($p) { return strtolower(rtrim(str_replace('\\', '/', $p), '/')); };
    if (substr($meta[0], 0, 5) !== 'root@' || $path($meta[1]) !== $path($r['data_dir'])
        || (int) $meta[2] !== $r['port']) {
        throw new RuntimeException('server identity differs');
    }
    if ($r['action'] === 'shutdown') {
        // Keep evidence that SHUTDOWN was attempted if the server closes
        // the connection before its reply arrives.
        $reply['state'] = 'shutdown_requested';
        $root->query('SHUTDOWN');
        $reply['state'] = 'shutdown';
    } elseif ($r['action'] === 'health') {
        $reply['state'] = 'healthy';
    } else {
        // Authenticate the intended existing account before diagnosing damage.
        // Bad saved credentials must never authorize an offline repair cycle.
        $reply['state'] = 'control_account_unverified';
        $user = $r['control_user'];
        $database = $r['database'];
        if (!is_string($user) || $user === '' || strcasecmp($user, 'root') === 0
            || strlen($user) > 128 || preg_match('/[\x00-\x1f\x7f]/', $user)
            || !is_string($database) || $database === '' || strlen($database) > 256
            || preg_match('/[\x00-\x1f\x7f]/', $database)
            || in_array(strtolower($database), ['mysql', 'sys', 'information_schema', 'performance_schema'], true)) {
            throw new RuntimeException('unsupported storage account/database');
        }
        try { $control = $connect($user, $r['control_password']); }
        catch (mysqli_sql_exception $e) {
            $reply['state'] = 'control_connect_failed';
            throw $e;
        }
        $matched = $control->query('SELECT CURRENT_USER()')->fetch_row()[0];
        $at = strrpos($matched, '@');
        if ($at === false || substr($matched, 0, $at) !== $user) {
            throw new RuntimeException('anonymous or different matched account');
        }
        $host = substr($matched, $at + 1);
        // Verify the account already exists; GRANT must never create a user.
        $exists = $root->prepare('SELECT COUNT(*) FROM mysql.user WHERE User=? AND Host=?');
        $exists->bind_param('ss', $user, $host);
        $exists->execute();
        $exists->bind_result($count);
        $exists->fetch();
        $exists->close();
        if ($count !== 1 && $count !== '1') { throw new RuntimeException('account not unique'); }
        $control->close();
        $reply['state'] = 'refused';
        // Check the database-grant table before attempting GRANT. Never infer
        // corruption from a denied storage SELECT.
        $engine = $root->query("SHOW TABLE STATUS FROM mysql LIKE 'db'")->fetch_assoc();
        $check = $root->query('CHECK TABLE mysql.db');
        $healthy = false;
        $failed = false;
        $corrupt = false;
        $upgrade = false;
        while ($row = $check->fetch_assoc()) {
            if ($row['Msg_type'] === 'status' && $row['Msg_text'] === 'OK') { $healthy = true; }
            // Consume every row: a later upgrade/error must override an OK
            // or corruption row. Only the server's explicit corruption
            // result authorizes the separately approved offline repair.
            if ($row['Msg_type'] === 'error') { $failed = true; }
            if ($row['Msg_type'] === 'error' && strcasecmp(trim($row['Msg_text']), 'Corrupt') === 0) { $corrupt = true; }
            if (preg_match('/upgrade|rebuild|\brepair\s+table\b/i', $row['Msg_text'])) { $upgrade = true; }
        }
        $check->free();
        if ($upgrade) {
            $reply['state'] = 'privilege_table_upgrade_required';
        } elseif (!$healthy || $failed) {
            $reply['state'] = !$corrupt ? 'privilege_table_unverified'
                : (strcasecmp($engine['Engine'] ?? '', 'Aria') === 0
                    ? 'privilege_table_corrupt' : 'unsupported_privilege_engine');
        } else {
            // Old MySQL/MariaDB GRANT can otherwise create a user after a
            // concurrent DROP USER. MySQL 8+ already disallows that behavior.
            $mode = (stripos($meta[3], 'MariaDB') !== false || (int) $meta[3] < 8)
                ? 'NO_BACKSLASH_ESCAPES,NO_AUTO_CREATE_USER' : 'NO_BACKSLASH_ESCAPES';
            $root->query("SET SESSION sql_mode='" . $mode . "'");
            $literal = static function ($s) { return "'" . str_replace("'", "''", $s) . "'"; };
            // Database-level grants interpret _ and % as wildcards even in
            // backticks. Escape them, unless MySQL partial_revokes makes
            // database names literal.
            $literalDatabase = false;
            if (stripos($meta[3], 'MariaDB') === false && (int) $meta[3] >= 8) {
                try { $literalDatabase = (bool) $root->query('SELECT @@partial_revokes')->fetch_row()[0]; }
                catch (mysqli_sql_exception $e) { if ($e->getCode() !== 1193) { throw $e; } }
            }
            $scope = $literalDatabase ? $database : strtr($database, ['\\' => '\\\\', '_' => '\\_', '%' => '\\%']);
            $identifier = '`' . str_replace('`', '``', $scope) . '`';
            $root->query('GRANT SELECT, INSERT, UPDATE, DELETE ON ' . $identifier . '.* TO '
                . $literal($user) . '@' . $literal($host));
            $reply['state'] = 'granted';
        }
    }
} catch (mysqli_sql_exception $e) {
    $reply['error_code'] = (int) $e->getCode();
} catch (Throwable $e) {
    // No raw errors, grants, account identities or credentials are returned.
}
echo json_encode($reply, JSON_THROW_ON_ERROR);
