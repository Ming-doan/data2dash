-- 001
SELECT id, name, country FROM customers ORDER BY id LIMIT 10;
-- ===
-- 002
SELECT `id`, `name`, `country` FROM `customers` WHERE `country` = 'US';
-- ===
-- 003
SELECT COUNT(*) AS total_orders, SUM(total_cents) AS gross_revenue FROM orders;
-- ===
-- 004
SELECT status, COUNT(*) AS cnt, ROUND(AVG(total_cents), 2) AS avg_total FROM orders GROUP BY status ORDER BY cnt DESC;
-- ===
-- 005
SELECT country, segment, COUNT(*) AS cust_count FROM customers GROUP BY country, segment HAVING COUNT(*) >= 1;
-- ===
-- 006
SELECT DISTINCT country FROM customers ORDER BY country;
-- ===
-- 007
SELECT o.id, c.name, o.total_cents FROM orders o INNER JOIN customers c ON o.customer_id = c.id ORDER BY o.id;
-- ===
-- 008
SELECT c.id, c.name, COALESCE(SUM(o.total_cents), 0) AS lifetime_spend FROM customers c LEFT JOIN orders o ON o.customer_id = c.id GROUP BY c.id, c.name;
-- ===
-- 009
SELECT p.category, SUM(oi.quantity * oi.unit_price_cents) AS category_revenue FROM order_items oi JOIN products p ON oi.product_id = p.id GROUP BY p.category;
-- ===
-- 010
SELECT o.id, o.total_cents - o.discount_cents AS net_cents FROM orders o WHERE o.total_cents > 1000 AND o.status <> 'cancelled';
-- ===
-- 011
SELECT id, name FROM customers WHERE email LIKE '%@example.com' ORDER BY id;
-- ===
-- 012
SELECT id, name FROM customers WHERE name REGEXP '^[A-Z]';
-- ===
-- 013
SELECT id, name FROM customers WHERE name RLIKE '^[A-Za-z ]+$';
-- ===
-- 014
SELECT id, name FROM customers WHERE country IN ('US', 'VN', 'JP') AND segment IS NOT NULL;
-- ===
-- 015
SELECT id, ordered_at FROM orders WHERE total_cents BETWEEN 500 AND 50000 ORDER BY ordered_at DESC LIMIT 0, 25;
-- ===
-- 016
SELECT id, total_cents, CASE WHEN total_cents >= 10000 THEN 'large' WHEN total_cents >= 2000 THEN 'medium' ELSE 'small' END AS tier FROM orders;
-- ===
-- 017
SELECT id, IFNULL(NULLIF(segment, ''), 'unknown') AS normalized_segment FROM customers;
-- ===
-- 018
SELECT id, IF(total_cents > 5000, 'high', 'normal') AS bucket FROM orders;
-- ===
-- 019
SELECT DATE_FORMAT(ordered_at, '%Y-%m-01') AS month, COUNT(*) AS orders_cnt, SUM(total_cents) AS rev FROM orders GROUP BY 1 ORDER BY 1;
-- ===
-- 020
SELECT YEAR(ordered_at) AS yr, MONTH(ordered_at) AS mo, COUNT(*) AS cnt FROM orders GROUP BY yr, mo;
-- ===
-- 021
SELECT id, DATE_ADD(ordered_at, INTERVAL 7 DAY) AS due_at, DATE_SUB(ordered_at, INTERVAL 1 DAY) AS prev_day FROM orders LIMIT 5;
-- ===
-- 022
SELECT id, DATEDIFF(CURRENT_DATE(), DATE(ordered_at)) AS age_days FROM orders LIMIT 10;
-- ===
-- 023
SELECT id, TIMESTAMPDIFF(HOUR, ordered_at, NOW()) AS age_hours FROM orders LIMIT 10;
-- ===
-- 024
SELECT id, ROW_NUMBER() OVER (PARTITION BY customer_id ORDER BY ordered_at DESC) AS rn FROM orders;
-- ===
-- 025
SELECT id, customer_id, total_cents, RANK() OVER (ORDER BY total_cents DESC) AS rnk, DENSE_RANK() OVER (ORDER BY total_cents DESC) AS drnk FROM orders;
-- ===
-- 026
SELECT id, customer_id, total_cents, SUM(total_cents) OVER (PARTITION BY customer_id ORDER BY ordered_at ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS running_spend FROM orders;
-- ===
-- 027
SELECT id, customer_id, ordered_at, LAG(ordered_at) OVER (PARTITION BY customer_id ORDER BY ordered_at) AS prev_order_at, LEAD(total_cents) OVER (PARTITION BY customer_id ORDER BY ordered_at) AS next_total FROM orders;
-- ===
-- 028
SELECT id, customer_id, FIRST_VALUE(total_cents) OVER (PARTITION BY customer_id ORDER BY ordered_at) AS first_total, LAST_VALUE(total_cents) OVER (PARTITION BY customer_id ORDER BY ordered_at ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING) AS last_total FROM orders;
-- ===
-- 029
SELECT id, total_cents, NTILE(4) OVER (ORDER BY total_cents) AS quartile FROM orders;
-- ===
-- 030
SELECT id, total_cents, PERCENT_RANK() OVER (ORDER BY total_cents) AS pct_rank, CUME_DIST() OVER (ORDER BY total_cents) AS cume_dist_val FROM orders;
-- ===
-- 031
SELECT id, total_cents, AVG(total_cents) OVER w AS avg_cust, COUNT(*) OVER w AS cnt_cust FROM orders WINDOW w AS (PARTITION BY customer_id ORDER BY ordered_at);
-- ===
-- 032
SELECT country, GROUP_CONCAT(name ORDER BY name SEPARATOR ', ') AS names FROM customers GROUP BY country;
-- ===
-- 033
SELECT id, JSON_UNQUOTE(JSON_EXTRACT(metadata_json, '$.plan')) AS plan_name FROM customers;
-- ===
-- 034
SELECT id, metadata_json->>'$.plan' AS plan_name, metadata_json->'$.limits.seats' AS seats FROM customers;
-- ===
-- 035
SELECT id, extra_json->>'$.shipping.country' AS ship_country FROM orders;
-- ===
-- 036
SELECT id FROM customers WHERE JSON_CONTAINS(metadata_json, '"pro"', '$.plan');
-- ===
-- 037
SELECT id, JSON_TYPE(metadata_json) AS kind, JSON_LENGTH(metadata_json) AS key_cnt FROM customers;
-- ===
-- 038
SELECT id, JSON_KEYS(metadata_json) AS keys_arr, JSON_VALID(metadata_json) AS is_valid FROM customers;
-- ===
-- 039
SELECT JSON_OBJECT('customer_id', id, 'country', country) AS doc FROM customers LIMIT 10;
-- ===
-- 040
SELECT country, JSON_ARRAYAGG(name) AS customer_names FROM customers GROUP BY country;
-- ===
-- 041
SELECT country, JSON_OBJECTAGG(id, name) AS id_to_name FROM customers GROUP BY country;
-- ===
-- 042
SELECT o.id, jt.tag FROM orders o, JSON_TABLE(COALESCE(JSON_EXTRACT(o.extra_json, '$.tags'), JSON_ARRAY()), '$[*]' COLUMNS (tag VARCHAR(64) PATH '$')) AS jt;
-- ===
-- 043
SELECT id FROM orders WHERE 'vip' MEMBER OF (COALESCE(JSON_EXTRACT(extra_json, '$.tags'), JSON_ARRAY()));
-- ===
-- 044
WITH paid_orders AS (SELECT id, customer_id, total_cents FROM orders WHERE status = 'paid') SELECT c.country, SUM(po.total_cents) AS paid_rev FROM paid_orders po JOIN customers c ON po.customer_id = c.id GROUP BY c.country;
-- ===
-- 045
WITH cust_totals AS (SELECT customer_id, SUM(total_cents) AS total_spend FROM orders GROUP BY customer_id), ranked AS (SELECT customer_id, total_spend, RANK() OVER (ORDER BY total_spend DESC) AS rnk FROM cust_totals) SELECT * FROM ranked WHERE rnk <= 10;
-- ===
-- 046
WITH RECURSIVE nums AS (SELECT 1 AS n UNION ALL SELECT n + 1 FROM nums WHERE n < 10) SELECT n FROM nums;
-- ===
-- 047
WITH tiers AS (SELECT 'gold' AS tier_name, 10000 AS min_cents UNION ALL SELECT 'silver', 1000) SELECT o.id, t.tier_name FROM orders o JOIN tiers t ON o.total_cents >= t.min_cents;
-- ===
-- 048
SELECT id, name FROM customers WHERE EXISTS (SELECT 1 FROM orders o WHERE o.customer_id = customers.id AND o.status = 'paid');
-- ===
-- 049
SELECT id, name FROM customers WHERE NOT EXISTS (SELECT 1 FROM orders o WHERE o.customer_id = customers.id AND o.status = 'refunded');
-- ===
-- 050
SELECT id, total_cents FROM orders WHERE customer_id IN (SELECT id FROM customers WHERE country = 'US');
-- ===
-- 051
SELECT id, total_cents FROM orders WHERE total_cents > (SELECT AVG(total_cents) FROM orders);
-- ===
-- 052
SELECT c.id, sub.order_cnt FROM customers c LEFT JOIN LATERAL (SELECT COUNT(*) AS order_cnt FROM orders o WHERE o.customer_id = c.id) sub ON TRUE;
-- ===
-- 053
SELECT id, name FROM customers UNION SELECT id, sku FROM products;
-- ===
-- 054
SELECT customer_id FROM orders WHERE status = 'paid' UNION ALL SELECT customer_id FROM events WHERE event_type = 'checkout';
-- ===
-- 055
SELECT customer_id FROM orders INTERSECT SELECT customer_id FROM events;
-- ===
-- 056
SELECT id FROM customers EXCEPT SELECT customer_id FROM orders;
-- ===
-- 057
SELECT country, segment, COUNT(*) AS cnt FROM customers GROUP BY country, segment WITH ROLLUP;
-- ===
-- 058
SELECT id, LOWER(TRIM(BOTH ' ' FROM name)) AS clean_name, CHAR_LENGTH(email) AS email_len FROM customers;
-- ===
-- 059
SELECT id, SUBSTRING(sku, 1, 3) AS sku_prefix, LOCATE('-', sku) AS dash_pos FROM products;
-- ===
-- 060
SELECT id, SUBSTRING_INDEX(email, '@', -1) AS email_domain FROM customers;
-- ===
-- 061
SELECT id, CONCAT(name, ' <', email, '>') AS label, CONCAT_WS('-', country, segment) AS tag FROM customers;
-- ===
-- 062
SELECT id, UPPER(LEFT(country, 2)) AS iso2, RIGHT(email, 11) AS domain_tail FROM customers;
-- ===
-- 063
SELECT id, REGEXP_REPLACE(sku, '[^A-Za-z0-9]', '-') AS clean_sku FROM products;
-- ===
-- 064
SELECT id, ROUND(total_cents / 100.0, 2) AS dollars, CEIL(total_cents / 100.0) AS ceil_dollars, FLOOR(total_cents / 100.0) AS floor_dollars FROM orders;
-- ===
-- 065
SELECT id, ABS(total_cents - discount_cents) AS abs_net, GREATEST(total_cents, 0) AS non_neg, LEAST(discount_cents, total_cents) AS capped_disc FROM orders;
-- ===
-- 066
SELECT id, total_cents DIV 100 AS whole_dollars, MOD(total_cents, 100) AS cents_rem FROM orders;
-- ===
-- 067
SELECT id, POW(2, 3) AS p, SQRT(16) AS s FROM customers LIMIT 5;
-- ===
-- 068
SELECT metric_date, country, revenue_cents, AVG(revenue_cents) OVER (PARTITION BY country ORDER BY metric_date ROWS BETWEEN 6 PRECEDING AND CURRENT ROW) AS ma7_revenue FROM daily_metrics;
-- ===
-- 069
SELECT metric_date, SUM(revenue_cents) AS day_rev, SUM(SUM(revenue_cents)) OVER (ORDER BY metric_date) AS cum_rev FROM daily_metrics GROUP BY metric_date ORDER BY metric_date;
-- ===
-- 070
SELECT metric_date, country, revenue_cents, revenue_cents / NULLIF(SUM(revenue_cents) OVER (PARTITION BY metric_date), 0) AS country_share FROM daily_metrics;
-- ===
-- 071
SELECT id, CAST(total_cents AS DECIMAL(12, 2)) / 100 AS amount FROM orders;
-- ===
-- 072
SELECT id, CAST(ordered_at AS DATE) AS order_date FROM orders LIMIT 10;
-- ===
-- 073
SELECT id FROM orders WHERE ordered_at >= NOW() - INTERVAL 30 DAY;
-- ===
-- 074
SELECT id, STR_TO_DATE('2026-01-15', '%Y-%m-%d') AS parsed_date FROM orders LIMIT 1;
-- ===
-- 075
SELECT CURRENT_DATE() AS today, CURRENT_TIMESTAMP() AS now_ts, UTC_TIMESTAMP() AS utc_ts;
-- ===
-- 076
SELECT id, SHA2(email, 256) AS email_hash FROM customers;
-- ===
-- 077
SELECT COUNT(DISTINCT customer_id) AS unique_buyers, COUNT(*) AS total_orders FROM orders;
-- ===
-- 078
SELECT STDDEV_POP(total_cents) AS std_pop, VAR_SAMP(total_cents) AS var_samp FROM orders;
-- ===
-- 079
SELECT id, segment <=> 'enterprise' AS is_enterprise_nullsafe FROM customers;
-- ===
-- 080
SELECT id, BIT_COUNT(id) AS bits, BIT_LENGTH(name) AS name_bits FROM customers LIMIT 5;
-- ===
-- 081
SELECT o.id, c.name FROM orders o STRAIGHT_JOIN customers c ON o.customer_id = c.id ORDER BY o.id;
-- ===
-- 082
SELECT o.id, oi.quantity FROM orders o RIGHT JOIN order_items oi ON oi.order_id = o.id;
-- ===
-- 083
SELECT a.id AS cust_a, b.id AS cust_b FROM customers a CROSS JOIN customers b WHERE a.id < b.id;
-- ===
-- 084
SELECT c.country, COUNT(DISTINCT o.id) AS orders_cnt, COALESCE(SUM(oi.quantity * oi.unit_price_cents), 0) AS items_rev FROM customers c LEFT JOIN orders o ON o.customer_id = c.id LEFT JOIN order_items oi ON oi.order_id = o.id GROUP BY c.country ORDER BY items_rev DESC;
-- ===
-- 085
SELECT e.event_type, COUNT(*) AS cnt, SUM(CASE WHEN JSON_UNQUOTE(JSON_EXTRACT(e.payload_json, '$.source')) = 'web' THEN 1 ELSE 0 END) AS web_cnt FROM events e GROUP BY e.event_type HAVING COUNT(*) > 0;
-- ===
-- 086
SELECT id, (SELECT COUNT(*) FROM order_items oi WHERE oi.order_id = o.id) AS line_items FROM orders o ORDER BY line_items DESC, id ASC;
-- ===
-- 087
SELECT p.id, p.sku, COALESCE(SUM(oi.quantity), 0) AS units_sold FROM products p LEFT JOIN order_items oi ON oi.product_id = p.id GROUP BY p.id, p.sku;
-- ===
-- 088
SELECT id, name FROM customers WHERE (country, segment) IN (('US', 'enterprise'), ('VN', 'startup'));
-- ===
-- 089
SELECT id, COALESCE(segment, 'none') AS seg FROM customers ORDER BY seg ASC, id DESC LIMIT 50;
-- ===
-- 090
SELECT status, SUM(CASE WHEN total_cents >= 5000 THEN 1 ELSE 0 END) AS high_val, SUM(CASE WHEN total_cents < 5000 THEN 1 ELSE 0 END) AS low_val FROM orders GROUP BY status;
-- ===
-- 091
SELECT id, LPAD(CAST(id AS CHAR), 6, '0') AS padded_id, RPAD(country, 4, '_') AS padded_country FROM customers;
-- ===
-- 092
SELECT id, REPLACE(name, ' ', '_') AS slug_name FROM customers;
-- ===
-- 093
SELECT id, QUARTER(ordered_at) AS qtr, WEEK(ordered_at) AS wk, DAYOFWEEK(ordered_at) AS dow FROM orders;
-- ===
-- 094
SELECT id, LAST_DAY(ordered_at) AS month_end, EXTRACT(DAY FROM ordered_at) AS dom FROM orders;
-- ===
-- 095
SELECT customer_id, MIN(ordered_at) AS first_order, MAX(ordered_at) AS last_order, TIMESTAMPDIFF(DAY, MIN(ordered_at), MAX(ordered_at)) AS tenure_days FROM orders GROUP BY customer_id;
-- ===
-- 096
SELECT id, CONVERT(name USING utf8mb4) AS utf8_name FROM customers LIMIT 5;
-- ===
-- 097
SELECT id, _utf8mb4'hello' AS greeting FROM customers LIMIT 1;
-- ===
-- 098
SELECT o.id, o.total_cents FROM orders o WHERE o.customer_id = ANY (SELECT id FROM customers WHERE country = 'US');
-- ===
-- 099
SELECT o.id, o.total_cents FROM orders o WHERE o.total_cents >= ALL (SELECT 0 UNION ALL SELECT 100);
-- ===
-- 100
SELECT id, total_cents & 1 AS is_odd, total_cents | 1 AS odd_or, total_cents << 1 AS doubled FROM orders LIMIT 5;
-- ===
-- 101
SELECT id, NOT (status = 'cancelled') AS is_active, (status = 'paid') XOR (discount_cents > 0) AS xor_flag FROM orders;
-- ===
-- 102
SELECT id, JSON_OVERLAPS(COALESCE(JSON_EXTRACT(extra_json, '$.tags'), JSON_ARRAY()), JSON_ARRAY('vip', 'beta')) AS has_special_tag FROM orders;
-- ===
-- 103
SELECT SQL_CALC_FOUND_ROWS id, name FROM customers ORDER BY id LIMIT 5;
-- ===
-- 104
SELECT id, name FROM customers USE INDEX (PRIMARY) WHERE id > 0 ORDER BY id LIMIT 5;
-- ===
-- 105
SELECT id, total_cents FROM orders WHERE total_cents > 0 AND (status = 'paid' OR status = 'shipped') ORDER BY total_cents DESC LIMIT 20;
