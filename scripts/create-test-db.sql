-- The dedicated test database the drawboy-postgres suite requires (it truncates tables
-- wherever it runs, so it refuses names not ending in _test).
CREATE DATABASE drawboy_test OWNER drawboy;
