<?php
// Run with php -n tests/storage_repair_protocol.php. No mysqli extension,
// database, network connection or XAMPP configuration is used.
if (extension_loaded('mysqli')) {
    fwrite(STDERR, "Run this fixture with -n and without mysqli.\n");
    exit(1);
}

if (getenv('XAMPP_STORAGE_PROTOCOL_FAKE') === '1') {
    define('MYSQLI_REPORT_ERROR', 1);
    define('MYSQLI_REPORT_STRICT', 2);
    define('MYSQLI_OPT_CONNECT_TIMEOUT', 0);
    define('MYSQLI_OPT_READ_TIMEOUT', 1);
    define('MYSQLI_OPT_LOCAL_INFILE', 2);
    $GLOBALS['trace'] = [];
    register_shutdown_function(static function () {
        fwrite(STDERR, json_encode($GLOBALS['trace'], JSON_THROW_ON_ERROR));
    });
    class mysqli_sql_exception extends RuntimeException {}
    function mysqli_report($flags) {}
    function mysqli_init() { return new ProtocolConnection(); }
    class ProtocolResult {
        private $rows;
        function __construct($rows) { $this->rows = $rows; }
        function fetch_row() { return array_shift($this->rows); }
        function fetch_assoc() { return array_shift($this->rows); }
        function free() {}
    }
    class ProtocolStatement {
        private $count;
        function bind_param($types, &$user, &$host) {}
        function execute() {}
        function bind_result(&$count) { $this->count =& $count; }
        function fetch() { $this->count = $GLOBALS['argv'][1] === 'missing_account' ? 0 : 1; }
        function close() {}
    }
    class ProtocolConnection {
        private $user;
        function options($option, $value) {}
        function real_connect($host, $user, $password, $database, $port, $socket, $flags) {
            $this->user = $user;
            $GLOBALS['trace'][] = 'connect:' . $user;
            if (($user === 'root' && $password !== 'root-fixture-secret')
                || ($user !== 'root' && $password !== 'control-fixture-secret')) {
                throw new mysqli_sql_exception('raw credential failure must not escape', 1045);
            }
        }
        function query($sql) {
            $GLOBALS['trace'][] = $sql;
            $scenario = $GLOBALS['argv'][1];
            if ($sql === 'SELECT CURRENT_USER(), @@datadir, @@port, VERSION()') {
                $user = in_array($scenario, ['create_not_root', 'probe_other_account'], true) ? 'other@localhost' : 'root@localhost';
                return new ProtocolResult([[$user, 'C:/fixture/mysql/data/', 3319, '10.4.32-MariaDB']]);
            }
            if ($sql === 'SELECT VERSION(), @@skip_name_resolve') {
                return new ProtocolResult([['10.4.32-MariaDB', 0]]);
            }
            if (preg_match('/\ASELECT 1 FROM `[^`]+`\.`[^`]+` LIMIT 0\z/', $sql)) {
                return new ProtocolResult([]);
            }
            if ($sql === 'SELECT CURRENT_USER()') {
                $user = $scenario === 'anonymous' ? '' : ($scenario === 'different_account' ? 'other' : $this->user);
                return new ProtocolResult([[$user . '@localhost']]);
            }
            if ($sql === "SHOW TABLE STATUS FROM mysql LIKE 'db'") {
                return new ProtocolResult([['Engine' => $scenario === 'unsupported_engine' ? 'InnoDB' : 'Aria']]);
            }
            if ($sql === 'CHECK TABLE mysql.db') {
                if ($scenario === 'check_denied') { throw new mysqli_sql_exception('raw check denied', 1142); }
                $cases = [
                    'upgrade' => [['Msg_type' => 'error', 'Msg_text' => 'Table upgrade required. Please do REPAIR TABLE mysql.db']],
                    'rebuild' => [['Msg_type' => 'error', 'Msg_text' => 'Table rebuild required']],
                    'unknown_check_error' => [['Msg_type' => 'error', 'Msg_text' => 'Unknown internal error']],
                    'empty_check' => [],
                    'ok_then_error' => [['Msg_type' => 'status', 'Msg_text' => 'OK'], ['Msg_type' => 'error', 'Msg_text' => 'Unknown internal error']],
                    'error_then_ok' => [['Msg_type' => 'error', 'Msg_text' => 'Unknown internal error'], ['Msg_type' => 'status', 'Msg_text' => 'OK']],
                    'corrupt_then_upgrade' => [['Msg_type' => 'error', 'Msg_text' => 'Corrupt'], ['Msg_type' => 'error', 'Msg_text' => 'Table upgrade required']],
                    'upgrade_then_corrupt' => [['Msg_type' => 'error', 'Msg_text' => 'Table upgrade required'], ['Msg_type' => 'error', 'Msg_text' => 'Corrupt']],
                    'upgrade_tool_advice' => [['Msg_type' => 'error', 'Msg_text' => 'Corrupt'], ['Msg_type' => 'note', 'Msg_text' => 'Please run mysql_upgrade']],
                    'warning_only' => [['Msg_type' => 'warning', 'Msg_text' => 'Table is marked as crashed']],
                ];
                if (array_key_exists($scenario, $cases)) { return new ProtocolResult($cases[$scenario]); }
                $damaged = in_array($scenario, ['corrupt', 'unsupported_engine', 'bad_control'], true);
                return new ProtocolResult([['Msg_type' => $damaged ? 'error' : 'status', 'Msg_text' => $damaged ? 'Corrupt' : 'OK']]);
            }
            if ($sql === 'SHUTDOWN') {
                if ($scenario === 'lost_shutdown') { throw new mysqli_sql_exception('raw lost reply', 2013); }
                return true;
            }
            if (str_starts_with($sql, 'SET SESSION sql_mode=') || str_starts_with($sql, 'GRANT SELECT, INSERT, UPDATE, DELETE ON ')
                || str_starts_with($sql, 'CREATE TABLE IF NOT EXISTS `')) {
                return true;
            }
            throw new RuntimeException('unexpected fixture SQL');
        }
        function prepare($sql) {
            $GLOBALS['trace'][] = $sql;
            if ($sql !== 'SELECT COUNT(*) FROM mysql.user WHERE User=? AND Host=?') { throw new RuntimeException('unexpected prepared SQL'); }
            return new ProtocolStatement();
        }
        function close() {}
    }
    return;
}

function verify($condition, $message) {
    if (!$condition) { throw new RuntimeException($message); }
}

$protocol = dirname(__DIR__) . '/src/phpmyadmin_update/storage_repair.php';
$cases = [
    'healthy' => 'granted', 'corrupt' => 'privilege_table_corrupt',
    'bad_control' => 'control_connect_failed', 'bad_root' => 'connect_failed',
    'anonymous' => 'control_account_unverified', 'different_account' => 'control_account_unverified',
    'missing_account' => 'control_account_unverified', 'system_database' => 'control_account_unverified',
    'unsupported_engine' => 'unsupported_privilege_engine', 'check_denied' => 'refused',
    'health' => 'healthy', 'shutdown' => 'shutdown', 'lost_shutdown' => 'shutdown_requested',
    'upgrade' => 'privilege_table_upgrade_required', 'rebuild' => 'privilege_table_upgrade_required',
    'unknown_check_error' => 'privilege_table_unverified', 'empty_check' => 'privilege_table_unverified',
    'ok_then_error' => 'privilege_table_unverified', 'error_then_ok' => 'privilege_table_unverified',
    'corrupt_then_upgrade' => 'privilege_table_upgrade_required', 'upgrade_then_corrupt' => 'privilege_table_upgrade_required',
    'warning_only' => 'privilege_table_unverified',
    'upgrade_tool_advice' => 'privilege_table_upgrade_required',
];
foreach ($cases as $scenario => $expected) {
    $request = [
        'action' => $scenario === 'health' ? 'health' : (in_array($scenario, ['shutdown', 'lost_shutdown'], true) ? 'shutdown' : 'grant'),
        'host' => '127.0.0.1', 'port' => 3319, 'data_dir' => 'C:/fixture/mysql/data',
        'root_password' => $scenario === 'bad_root' ? 'bad-fixture-secret' : 'root-fixture-secret',
        'control_user' => 'fixture_control', 'control_password' => $scenario === 'bad_control' ? 'bad-fixture-secret' : 'control-fixture-secret',
        'database' => $scenario === 'system_database' ? 'mysql' : 'pma_fixture',
    ];
    putenv('XAMPP_STORAGE_PROTOCOL_FAKE=1');
    $child = proc_open([PHP_BINARY, '-n', '-d', 'auto_prepend_file=' . __FILE__, '-f', $protocol, '--', $scenario],
        [0 => ['pipe', 'r'], 1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes);
    putenv('XAMPP_STORAGE_PROTOCOL_FAKE');
    verify(is_resource($child), 'fixture child did not start');
    fwrite($pipes[0], json_encode($request, JSON_THROW_ON_ERROR));
    fclose($pipes[0]);
    $output = stream_get_contents($pipes[1]);
    $errors = stream_get_contents($pipes[2]);
    fclose($pipes[1]);
    fclose($pipes[2]);
    verify(proc_close($child) === 0, "$scenario: child failed: $errors");
    $reply = json_decode($output, true, 32, JSON_THROW_ON_ERROR);
    $trace = json_decode($errors, true, 32, JSON_THROW_ON_ERROR);
    verify($reply['state'] === $expected, "$scenario: wrong state: $output");
    verify(!str_contains($output, 'fixture-secret') && !str_contains($output, 'raw '), "$scenario: private error escaped");
    $checks = array_keys($trace, 'CHECK TABLE mysql.db', true);
    $grants = array_values(array_filter($trace, static fn($sql) => str_starts_with($sql, 'GRANT ')));
    verify(count($grants) === ($scenario === 'healthy' ? 1 : 0), "$scenario: unexpected grant");
    if (in_array($expected, ['control_connect_failed', 'control_account_unverified', 'connect_failed'], true)) {
        verify($checks === [], "$scenario: damage diagnosis ran before account verification");
    }
    if ($checks !== []) {
        $verified = array_search('SELECT COUNT(*) FROM mysql.user WHERE User=? AND Host=?', $trace, true);
        verify($verified !== false && $verified < $checks[0], "$scenario: account verification was too late");
    }
    if ($scenario === 'healthy') {
        verify($grants[0] === "GRANT SELECT, INSERT, UPDATE, DELETE ON `pma\\_fixture`.* TO 'fixture_control'@'localhost'", 'grant scope changed');
    }
    if (in_array($scenario, ['health', 'shutdown', 'lost_shutdown'], true)) {
        verify(!in_array('connect:fixture_control', $trace, true), "$scenario: service recovery incorrectly required control login");
    }
    echo "ok $scenario\n";
}

// Missing-table creation: the server's identity is checked on the writing
// connection, and a different server never receives a CREATE.
$create = dirname(__DIR__) . '/src/phpmyadmin_update/storage_create.php';
$createCases = [
    'create_ok' => ['C:\\fixture\\mysql\\data', 3319, 'ok'],
    'create_other_datadir' => ['D:/other/mysql/data', 3319, 'wrong_server'],
    'create_other_port' => ['C:/fixture/mysql/data', 3320, 'wrong_server'],
    'create_not_root' => ['C:/fixture/mysql/data', 3319, 'wrong_server'],
];
foreach ($createCases as $scenario => [$dataDir, $port, $expected]) {
    $request = [
        'host' => '127.0.0.1', 'port' => $port, 'data_dir' => $dataDir, 'password' => 'root-fixture-secret',
        'statements' => ['CREATE TABLE IF NOT EXISTS `pma_fixture`.`pma__bookmark` (id INT);'],
    ];
    putenv('XAMPP_STORAGE_PROTOCOL_FAKE=1');
    $child = proc_open([PHP_BINARY, '-n', '-d', 'auto_prepend_file=' . __FILE__, '-f', $create, '--', $scenario],
        [0 => ['pipe', 'r'], 1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes);
    putenv('XAMPP_STORAGE_PROTOCOL_FAKE');
    verify(is_resource($child), 'fixture child did not start');
    fwrite($pipes[0], json_encode($request, JSON_THROW_ON_ERROR));
    fclose($pipes[0]);
    $output = stream_get_contents($pipes[1]);
    $errors = stream_get_contents($pipes[2]);
    fclose($pipes[1]);
    fclose($pipes[2]);
    verify(proc_close($child) === 0, "$scenario: child failed: $errors");
    $trace = json_decode($errors, true, 32, JSON_THROW_ON_ERROR);
    verify($output === $expected, "$scenario: wrong reply: $output");
    $creates = array_keys(array_filter($trace, static fn($sql) => str_starts_with($sql, 'CREATE ')));
    $identity = array_search('SELECT CURRENT_USER(), @@datadir, @@port, VERSION()', $trace, true);
    verify($identity !== false, "$scenario: server identity was not checked");
    if ($expected === 'ok') {
        verify(count($creates) === 1 && $creates[0] > $identity, "$scenario: CREATE before the identity check");
    } else {
        verify($creates === [], "$scenario: a CREATE reached a different server");
    }
    echo "ok $scenario\n";
}

// Read-only storage probe: the same identity check, before any table is read,
// and a different server's tables are never reported.
$probe = dirname(__DIR__) . '/src/phpmyadmin_update/storage_probe.php';
$probeCases = [
    'probe_ok' => ['C:\\fixture\\mysql\\data', 3319, false],
    'probe_other_datadir' => ['D:/other/mysql/data', 3319, true],
    'probe_other_port' => ['C:/fixture/mysql/data', 3320, true],
    'probe_other_account' => ['C:/fixture/mysql/data', 3319, true],
];
foreach ($probeCases as $scenario => [$dataDir, $port, $refused]) {
    $request = [
        'host' => '127.0.0.1', 'port' => $port, 'user' => 'root', 'password' => 'root-fixture-secret',
        'database' => 'pma_fixture', 'tables' => ['pma__bookmark', 'pma__relation'], 'data_dir' => $dataDir,
    ];
    putenv('XAMPP_STORAGE_PROTOCOL_FAKE=1');
    $child = proc_open([PHP_BINARY, '-n', '-d', 'auto_prepend_file=' . __FILE__, '-f', $probe, '--', $scenario],
        [0 => ['pipe', 'r'], 1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes);
    putenv('XAMPP_STORAGE_PROTOCOL_FAKE');
    verify(is_resource($child), 'fixture child did not start');
    fwrite($pipes[0], json_encode($request, JSON_THROW_ON_ERROR));
    fclose($pipes[0]);
    $output = stream_get_contents($pipes[1]);
    $errors = stream_get_contents($pipes[2]);
    fclose($pipes[1]);
    fclose($pipes[2]);
    verify(proc_close($child) === 0, "$scenario: child failed: $errors");
    $reply = json_decode($output, true, 32, JSON_THROW_ON_ERROR);
    $trace = json_decode($errors, true, 32, JSON_THROW_ON_ERROR);
    verify(!str_contains($output, 'fixture-secret'), "$scenario: credentials escaped");
    $identity = array_search('SELECT CURRENT_USER(), @@datadir, @@port, VERSION()', $trace, true);
    $reads = array_keys(array_filter($trace, static fn($sql) => str_starts_with($sql, 'SELECT 1 FROM ')));
    verify($identity !== false, "$scenario: server identity was not checked");
    if ($refused) {
        verify($reply['wrong_server'] === true && $reply['ok'] === false, "$scenario: wrong reply: $output");
        verify($reply['tables'] === [] && $reply['version'] === null, "$scenario: another server's evidence was returned");
        verify($reads === [], "$scenario: a table was read on a different server");
    } else {
        verify($reply['ok'] === true && $reply['wrong_server'] === false && $reply['tables'] === ['ok', 'ok'],
            "$scenario: wrong reply: $output");
        verify(count($reads) === 2 && $reads[0] > $identity, "$scenario: a table was read before the identity check");
    }
    echo "ok $scenario\n";
}
echo "All storage protocol checks passed (fake database calls only).\n";
