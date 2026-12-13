-- (comment)
-- (comment)
SET NAMES utf8mb4;
SET SESSION sql_mode = 'STRICT_ALL_TABLES,NO_BACKSLASH_ESCAPES,NO_ENGINE_SUBSTITUTION';
SET SESSION time_zone = '+00:00';
CREATE TABLE `haplak_export` (
  k VARCHAR(255) NOT NULL PRIMARY KEY,
  v TEXT NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
-- (comment)
CREATE TABLE `account` (
  `id` BIGINT UNSIGNED NOT NULL,
  `email` VARCHAR(768) NOT NULL,
  `name` LONGTEXT NOT NULL,
  `balance_pence` BIGINT NOT NULL,
  `tags` JSON,
  `opened_at_ms` DATETIME(6) NOT NULL,
  `note` LONGTEXT,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
START TRANSACTION;
INSERT INTO `account` (`id`, `email`, `name`, `balance_pence`, `tags`, `opened_at_ms`, `note`) VALUES
(1, 'user1@example.org', 'User O''1', -150, '["a\tb","t1"]', '2025-12-05 10:00:00.001000', NULL),
(2, 'user2@example.org', 'User O''2', -50, '["a\tb","t2"]', '2025-12-05 10:00:00.002000', 'line one
line two \ 2'),
(3, 'user3@example.org', 'User O''3', 50, '["a\tb","t3"]', '2025-12-05 10:00:00.003000', NULL),
(4, 'user4@example.org', 'User O''4', 150, '["a\tb","t4"]', '2025-12-05 10:00:00.004000', 'line one
line two \ 4');
COMMIT;
CREATE UNIQUE INDEX IF NOT EXISTS `account__email` ON `account` (`email`);
-- (comment)
CREATE TABLE `event` (
  `id` VARCHAR(768) NOT NULL,
  `kind` LONGTEXT NOT NULL,
  `at` DATETIME(6) NOT NULL,
  `data` LONGBLOB NOT NULL,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;
START TRANSACTION;
INSERT INTO `event` (`id`, `kind`, `at`, `data`) VALUES
('["ev0",0]', 'login', '2023-11-14 22:13:20.123000', X'0000ff'),
('["ev1",1]', 'login', '2023-11-14 22:13:20.124000', X'0001ff'),
('["ev2",2]', 'login', '2023-11-14 22:13:20.125000', X'0002ff');
COMMIT;
DELETE FROM `haplak_export` WHERE k IN ('cluster', 'next_slot', 'time', 'format', 'model:account', 'model:event');
INSERT INTO `haplak_export` (k, v) VALUES ('cluster', 'haplak'), ('next_slot', '2'), ('time', 'TIME'), ('format', 'haplak-export 1 mariadb'), ('model:account', '1:c65072706ce701cd3fc315e2bf1e4c91a4b9e6676cfa46653d9e6c3c3ef45278'), ('model:event', '1:498cad160026579738198f228f4c90de02674aad67d0bd67705410be15096cbf');
