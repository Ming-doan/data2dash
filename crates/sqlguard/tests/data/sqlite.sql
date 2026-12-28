-- 001
SELECT id, name, country FROM customers ORDER BY id LIMIT 10;
-- ===
-- 002
SELECT "id", "name", "country" FROM "customers" WHERE "country" = 'US';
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
SELECT id, sku FROM products WHERE sku GLOB 'SKU-*';
-- ===
-- 013
SELECT id, name FROM customers WHERE country IN ('US', 'VN', 'JP') AND segment IS NOT NULL;
-- ===
-- 014
SELECT id, ordered_at FROM orders WHERE total_cents BETWEEN 500 AND 50000 ORDER BY ordered_at DESC LIMIT 25 OFFSET 0;
-- ===
-- 015
SELECT id, ordered_at FROM orders ORDER BY id LIMIT 0, 10;
-- ===
-- 016
SELECT id, total_cents, CASE WHEN total_cents >= 10000 THEN 'large' WHEN total_cents >= 2000 THEN 'medium' ELSE 'small' END AS tier FROM orders;
-- ===
-- 017
SELECT id, IFNULL(NULLIF(segment, ''), 'unknown') AS normalized_segment FROM customers;
-- ===
-- 018
SELECT id, IIF(total_cents > 5000, 'high', 'normal') AS bucket FROM orders;
-- ===
-- 019
SELECT strftime('%Y-%m-01', ordered_at) AS month, COUNT(*) AS orders_cnt, SUM(total_cents) AS rev FROM orders GROUP BY 1 ORDER BY 1;
-- ===
-- 020
SELECT strftime('%Y', ordered_at) AS yr, strftime('%m', ordered_at) AS mo, COUNT(*) AS cnt FROM orders GROUP BY 1, 2;
-- ===
-- 021
SELECT id, datetime(ordered_at, '+7 days') AS due_at, date(ordered_at, '-1 day') AS prev_day FROM orders LIMIT 5;
-- ===
-- 022
SELECT id, CAST(julianday('2026-12-28') - julianday(ordered_at) AS INTEGER) AS age_days FROM orders LIMIT 10;
-- ===
-- 023
SELECT id, ROW_NUMBER() OVER (PARTITION BY customer_id ORDER BY ordered_at DESC) AS rn FROM orders;
-- ===
-- 024
SELECT id, customer_id, total_cents, RANK() OVER (ORDER BY total_cents DESC) AS rnk, DENSE_RANK() OVER (ORDER BY total_cents DESC) AS drnk FROM orders;
-- ===
-- 025
SELECT id, customer_id, total_cents, SUM(total_cents) OVER (PARTITION BY customer_id ORDER BY ordered_at ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS running_spend FROM orders;
-- ===
-- 026
SELECT id, customer_id, ordered_at, LAG(ordered_at) OVER (PARTITION BY customer_id ORDER BY ordered_at) AS prev_order_at, LEAD(total_cents) OVER (PARTITION BY customer_id ORDER BY ordered_at) AS next_total FROM orders;
-- ===
-- 027
SELECT id, customer_id, FIRST_VALUE(total_cents) OVER (PARTITION BY customer_id ORDER BY ordered_at) AS first_total, LAST_VALUE(total_cents) OVER (PARTITION BY customer_id ORDER BY ordered_at ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING) AS last_total FROM orders;
-- ===
-- 028
SELECT id, total_cents, NTILE(4) OVER (ORDER BY total_cents) AS quartile FROM orders;
-- ===
-- 029
SELECT id, total_cents, PERCENT_RANK() OVER (ORDER BY total_cents) AS pct_rank, CUME_DIST() OVER (ORDER BY total_cents) AS cume_dist FROM orders;
-- ===
-- 030
SELECT id, total_cents, AVG(total_cents) OVER w AS avg_cust, COUNT(*) OVER w AS cnt_cust FROM orders WINDOW w AS (PARTITION BY customer_id ORDER BY ordered_at);
-- ===
-- 031
SELECT customer_id, COUNT(*) FILTER (WHERE status = 'paid') AS paid_orders, COUNT(*) FILTER (WHERE status = 'refunded') AS refunded_orders FROM orders GROUP BY customer_id;
-- ===
-- 032
SELECT country, GROUP_CONCAT(name, ', ') AS names FROM customers GROUP BY country;
-- ===
-- 033
SELECT id, json_extract(metadata_json, '$.plan') AS plan_name, json_extract(metadata_json, '$.limits.seats') AS seats FROM customers;
-- ===
-- 034
SELECT id, metadata_json->>'$.plan' AS plan_name, metadata_json->'$.limits.seats' AS seats FROM customers;
-- ===
-- 035
SELECT id, extra_json->>'$.shipping.country' AS ship_country FROM orders;
-- ===
-- 036
SELECT customers.id, json_type(metadata_json) AS kind, json_array_length(COALESCE(json_extract(extra_json, '$.tags'), '[]')) AS tag_cnt FROM customers JOIN orders ON orders.customer_id = customers.id;
-- ===
-- 037
SELECT c.id, kv.key, kv.value FROM customers c, json_each(c.metadata_json) AS kv;
-- ===
-- 038
SELECT o.id, elem.value FROM orders o, json_each(COALESCE(json_extract(o.extra_json, '$.tags'), '[]')) AS elem;
-- ===
-- 039
SELECT c.id, jt.key, jt.type FROM customers c, json_tree(c.metadata_json) AS jt WHERE jt.atom IS NOT NULL;
-- ===
-- 040
SELECT json_object('customer_id', id, 'country', country) AS doc FROM customers LIMIT 10;
-- ===
-- 041
SELECT country, json_group_array(name) AS customer_names FROM customers GROUP BY country;
-- ===
-- 042
SELECT country, json_group_object(CAST(id AS TEXT), name) AS id_to_name FROM customers GROUP BY country;
-- ===
-- 043
SELECT id, json_valid(metadata_json) AS is_valid FROM customers;
-- ===
-- 044
WITH paid_orders AS (SELECT id, customer_id, total_cents FROM orders WHERE status = 'paid') SELECT c.country, SUM(po.total_cents) AS paid_rev FROM paid_orders po JOIN customers c ON po.customer_id = c.id GROUP BY c.country;
-- ===
-- 045
WITH cust_totals AS (SELECT customer_id, SUM(total_cents) AS total_spend FROM orders GROUP BY customer_id), ranked AS (SELECT customer_id, total_spend, RANK() OVER (ORDER BY total_spend DESC) AS rnk FROM cust_totals) SELECT * FROM ranked WHERE rnk <= 10;
-- ===
-- 046
WITH RECURSIVE nums(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM nums WHERE n < 10) SELECT n FROM nums;
-- ===
-- 047
WITH tiers(tier_name, min_cents) AS (VALUES ('gold', 10000), ('silver', 1000)) SELECT o.id, t.tier_name FROM orders o JOIN tiers t ON o.total_cents >= t.min_cents;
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
SELECT id, name FROM customers UNION SELECT id, sku FROM products;
-- ===
-- 053
SELECT customer_id FROM orders WHERE status = 'paid' UNION ALL SELECT customer_id FROM events WHERE event_type = 'checkout';
-- ===
-- 054
SELECT customer_id FROM orders INTERSECT SELECT customer_id FROM events;
-- ===
-- 055
SELECT id FROM customers EXCEPT SELECT customer_id FROM orders;
-- ===
-- 056
SELECT id, LOWER(TRIM(name, ' ')) AS clean_name, LENGTH(email) AS email_len FROM customers;
-- ===
-- 057
SELECT id, SUBSTR(sku, 1, 3) AS sku_prefix, INSTR(sku, '-') AS dash_pos FROM products;
-- ===
-- 058
SELECT id, REPLACE(name, ' ', '_') AS slug_name FROM customers;
-- ===
-- 059
SELECT id, UPPER(SUBSTR(country, 1, 2)) AS iso2, printf('%s <%s>', name, email) AS formatted FROM customers;
-- ===
-- 060
SELECT id, ROUND(total_cents / 100.0, 2) AS dollars, ABS(total_cents - discount_cents) AS abs_net FROM orders;
-- ===
-- 061
SELECT id, MAX(total_cents, 0) AS non_neg, MIN(discount_cents, total_cents) AS capped_disc FROM orders;
-- ===
-- 062
SELECT TOTAL(total_cents) AS total_sum FROM orders;
-- ===
-- 063
SELECT metric_date, country, revenue_cents, AVG(revenue_cents) OVER (PARTITION BY country ORDER BY metric_date ROWS BETWEEN 6 PRECEDING AND CURRENT ROW) AS ma7_revenue FROM daily_metrics;
-- ===
-- 064
SELECT metric_date, SUM(revenue_cents) AS day_rev, SUM(SUM(revenue_cents)) OVER (ORDER BY metric_date) AS cum_rev FROM daily_metrics GROUP BY metric_date ORDER BY metric_date;
-- ===
-- 065
SELECT metric_date, country, revenue_cents, CAST(revenue_cents AS REAL) / NULLIF(SUM(revenue_cents) OVER (PARTITION BY metric_date), 0) AS country_share FROM daily_metrics;
-- ===
-- 066
SELECT id, CAST(total_cents AS REAL) / 100.0 AS amount FROM orders;
-- ===
-- 067
SELECT date('now') AS today, datetime('now') AS now_ts;
-- ===
-- 068
SELECT id, hex(name) AS hex_name FROM customers LIMIT 5;
-- ===
-- 069
SELECT COUNT(DISTINCT customer_id) AS unique_buyers, COUNT(*) AS total_orders FROM orders;
-- ===
-- 070
SELECT id, segment IS NULL AS is_null_seg, segment NOTNULL AS has_seg FROM customers;
-- ===
-- 071
SELECT id, segment IS 'enterprise' AS is_ent, segment IS NOT 'free' AS not_free FROM customers;
-- ===
-- 072
SELECT o.id, c.name FROM orders o INDEXED BY idx_orders_customer_id JOIN customers c ON o.customer_id = c.id WHERE o.customer_id > 0;
-- ===
-- 073
SELECT a.id AS cust_a, b.id AS cust_b FROM customers a CROSS JOIN customers b WHERE a.id < b.id;
-- ===
-- 074
SELECT c.country, COUNT(DISTINCT o.id) AS orders_cnt, COALESCE(SUM(oi.quantity * oi.unit_price_cents), 0) AS items_rev FROM customers c LEFT JOIN orders o ON o.customer_id = c.id LEFT JOIN order_items oi ON oi.order_id = o.id GROUP BY c.country ORDER BY items_rev DESC;
-- ===
-- 075
SELECT e.event_type, COUNT(*) AS cnt, COUNT(*) FILTER (WHERE json_extract(e.payload_json, '$.source') = 'web') AS web_cnt FROM events e GROUP BY e.event_type HAVING COUNT(*) > 0;
-- ===
-- 076
SELECT id, (SELECT COUNT(*) FROM order_items oi WHERE oi.order_id = o.id) AS line_items FROM orders o ORDER BY line_items DESC, id ASC;
-- ===
-- 077
SELECT p.id, p.sku, COALESCE(SUM(oi.quantity), 0) AS units_sold FROM products p LEFT JOIN order_items oi ON oi.product_id = p.id GROUP BY p.id, p.sku;
-- ===
-- 078
SELECT id, name FROM customers WHERE (country, segment) IN (VALUES ('US', 'enterprise'), ('VN', 'startup'));
-- ===
-- 079
SELECT id, COALESCE(segment, 'none') AS seg FROM customers ORDER BY seg ASC NULLS LAST, id DESC LIMIT 50;
-- ===
-- 080
SELECT status, SUM(CASE WHEN total_cents >= 5000 THEN 1 ELSE 0 END) AS high_val, SUM(CASE WHEN total_cents < 5000 THEN 1 ELSE 0 END) AS low_val FROM orders GROUP BY status;
-- ===
-- 081
SELECT orders.id, typeof(total_cents) AS val_type, unicode(country) AS first_code FROM orders JOIN customers ON customers.id = orders.customer_id LIMIT 5;
-- ===
-- 082
SELECT id, total_cents & 1 AS is_odd, total_cents | 1 AS odd_or, total_cents << 1 AS doubled FROM orders LIMIT 5;
-- ===
-- 083
SELECT id, NOT (status = 'cancelled') AS is_active FROM orders;
-- ===
-- 084
SELECT customer_id, MIN(ordered_at) AS first_order, MAX(ordered_at) AS last_order FROM orders GROUP BY customer_id;
-- ===
-- 085
SELECT id, name FROM customers WHERE name LIKE 'A%' ESCAPE '\';
-- ===
-- 086
SELECT id, name FROM customers WHERE id IN ();
-- ===
-- 087
SELECT o.id, o.total_cents FROM orders o WHERE o.total_cents > 0 AND (o.status = 'paid' OR o.status = 'shipped') ORDER BY o.total_cents DESC LIMIT 20;
-- ===
-- 088
SELECT p.category, AVG(oi.unit_price_cents) AS avg_unit_price, SUM(oi.quantity) AS total_qty FROM order_items oi INNER JOIN products p ON oi.product_id = p.id GROUP BY p.category HAVING SUM(oi.quantity) > 0;
-- ===
-- 089
SELECT c.segment, COUNT(o.id) AS orders_count, SUM(COALESCE(o.total_cents, 0)) AS segment_rev FROM customers c LEFT JOIN orders o ON c.id = o.customer_id GROUP BY c.segment;
-- ===
-- 090
SELECT id, total_cents - discount_cents AS net_cents, discount_cents * 100.0 / NULLIF(total_cents, 0) AS discount_pct FROM orders;
-- ===
-- 091
SELECT event_type, MIN(occurred_at) AS earliest, MAX(occurred_at) AS latest, COUNT(DISTINCT customer_id) AS actors FROM events GROUP BY event_type;
-- ===
-- 092
SELECT country, SUM(revenue_cents) AS rev, SUM(orders_count) AS orders_cnt, ROUND(SUM(revenue_cents) * 1.0 / NULLIF(SUM(orders_count), 0), 2) AS aov_cents FROM daily_metrics GROUP BY country;
-- ===
-- 093
SELECT id, (total_cents - discount_cents) AS net FROM orders WHERE net > 0 ORDER BY net DESC;
-- ===
-- 094
SELECT c.customer_id, c.name, o.id AS order_id FROM (SELECT id AS customer_id, name FROM customers) c INNER JOIN orders o USING (customer_id);
-- ===
-- 095
SELECT o.id, c.name FROM orders o INNER JOIN customers c ON o.customer_id = c.id ORDER BY o.id LIMIT 10;
-- ===
-- 096
SELECT id, name || ' (' || country || ')' AS display_name FROM customers ORDER BY id;
-- ===
-- 097
SELECT id, COALESCE(json_extract(attributes_json, '$.color'), 'default') AS color FROM products;
-- ===
-- 098
SELECT id, json_quote(name) AS quoted_name FROM customers LIMIT 5;
-- ===
-- 099
SELECT id, sign(total_cents - discount_cents) AS net_sign FROM orders LIMIT 5;
-- ===
-- 100
SELECT id, total_cents / 100 AS whole_dollars, total_cents % 100 AS rem_cents FROM orders;
-- ===
-- 101
SELECT id, instr(email, '@') AS at_pos, substr(email, instr(email, '@') + 1) AS domain FROM customers;
-- ===
-- 102
SELECT country, COUNT(*) AS cust_cnt FROM customers GROUP BY country ORDER BY cust_cnt DESC, country ASC LIMIT 5;
-- ===
-- 103
SELECT o.id, oi.id AS item_id FROM orders o LEFT OUTER JOIN order_items oi ON oi.order_id = o.id ORDER BY o.id, oi.id;
-- ===
-- 104
SELECT id, name FROM customers WHERE lower(country) = 'us' AND length(name) > 2;
-- ===
-- 105
SELECT metric_date, country, revenue_cents, DENSE_RANK() OVER (PARTITION BY metric_date ORDER BY revenue_cents DESC) AS daily_rank FROM daily_metrics;
