-- 001
SELECT id, name, country FROM customers ORDER BY id LIMIT 10;
-- ===
-- 002
SELECT COUNT(*) AS total_orders, SUM(total_cents) AS gross_revenue FROM orders;
-- ===
-- 003
SELECT status, COUNT(*) AS cnt, AVG(total_cents)::numeric(12,2) AS avg_total FROM orders GROUP BY status ORDER BY cnt DESC;
-- ===
-- 004
SELECT country, segment, COUNT(*) AS cust_count FROM customers GROUP BY country, segment HAVING COUNT(*) >= 1;
-- ===
-- 005
SELECT DISTINCT country FROM customers ORDER BY country;
-- ===
-- 006
SELECT DISTINCT ON (customer_id) customer_id, id AS latest_order_id, ordered_at FROM orders ORDER BY customer_id, ordered_at DESC;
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
SELECT id, name FROM customers WHERE email ILIKE '%@example.com' ORDER BY id;
-- ===
-- 012
SELECT id, name FROM customers WHERE name ~ '^[A-Z]' AND name !~ 'test';
-- ===
-- 013
SELECT id, name FROM customers WHERE country IN ('US', 'VN', 'JP') AND segment IS NOT NULL;
-- ===
-- 014
SELECT id, ordered_at FROM orders WHERE total_cents BETWEEN 500 AND 50000 ORDER BY ordered_at DESC LIMIT 25 OFFSET 0;
-- ===
-- 015
SELECT id, total_cents, CASE WHEN total_cents >= 10000 THEN 'large' WHEN total_cents >= 2000 THEN 'medium' ELSE 'small' END AS tier FROM orders;
-- ===
-- 016
SELECT id, COALESCE(NULLIF(segment, ''), 'unknown') AS normalized_segment FROM customers;
-- ===
-- 017
SELECT DATE_TRUNC('month', ordered_at) AS month, COUNT(*) AS orders_cnt, SUM(total_cents) AS rev FROM orders GROUP BY 1 ORDER BY 1;
-- ===
-- 018
SELECT EXTRACT(YEAR FROM ordered_at)::int AS yr, EXTRACT(MONTH FROM ordered_at)::int AS mo, COUNT(*) AS cnt FROM orders GROUP BY 1, 2;
-- ===
-- 019
SELECT id, ordered_at AT TIME ZONE 'UTC' AS ordered_utc FROM orders LIMIT 5;
-- ===
-- 020
SELECT id, ordered_at + INTERVAL '7 days' AS due_at FROM orders LIMIT 5;
-- ===
-- 021
SELECT id, ROW_NUMBER() OVER (PARTITION BY customer_id ORDER BY ordered_at DESC) AS rn FROM orders;
-- ===
-- 022
SELECT id, customer_id, total_cents, RANK() OVER (ORDER BY total_cents DESC) AS rnk, DENSE_RANK() OVER (ORDER BY total_cents DESC) AS drnk FROM orders;
-- ===
-- 023
SELECT id, customer_id, total_cents, SUM(total_cents) OVER (PARTITION BY customer_id ORDER BY ordered_at ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) AS running_spend FROM orders;
-- ===
-- 024
SELECT id, customer_id, ordered_at, LAG(ordered_at) OVER (PARTITION BY customer_id ORDER BY ordered_at) AS prev_order_at, LEAD(total_cents) OVER (PARTITION BY customer_id ORDER BY ordered_at) AS next_total FROM orders;
-- ===
-- 025
SELECT id, customer_id, FIRST_VALUE(total_cents) OVER (PARTITION BY customer_id ORDER BY ordered_at) AS first_total, LAST_VALUE(total_cents) OVER (PARTITION BY customer_id ORDER BY ordered_at ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING) AS last_total FROM orders;
-- ===
-- 026
SELECT id, total_cents, NTILE(4) OVER (ORDER BY total_cents) AS quartile FROM orders;
-- ===
-- 027
SELECT id, total_cents, PERCENT_RANK() OVER (ORDER BY total_cents) AS pct_rank, CUME_DIST() OVER (ORDER BY total_cents) AS cume_dist FROM orders;
-- ===
-- 028
SELECT id, total_cents, AVG(total_cents) OVER w AS avg_cust, COUNT(*) OVER w AS cnt_cust FROM orders WINDOW w AS (PARTITION BY customer_id ORDER BY ordered_at);
-- ===
-- 029
SELECT customer_id, COUNT(*) FILTER (WHERE status = 'paid') AS paid_orders, COUNT(*) FILTER (WHERE status = 'refunded') AS refunded_orders FROM orders GROUP BY customer_id;
-- ===
-- 030
SELECT category, PERCENTILE_CONT(0.5) WITHIN GROUP (ORDER BY price_cents) AS median_price FROM products GROUP BY category;
-- ===
-- 031
SELECT category, PERCENTILE_DISC(0.9) WITHIN GROUP (ORDER BY price_cents) AS p90_price FROM products GROUP BY category;
-- ===
-- 032
SELECT STRING_AGG(name, ', ' ORDER BY name) AS names FROM customers GROUP BY country;
-- ===
-- 033
SELECT ARRAY_AGG(id ORDER BY id) AS order_ids FROM orders GROUP BY customer_id;
-- ===
-- 034
SELECT id, metadata_json->>'plan' AS plan_name, (metadata_json->'limits'->>'seats')::int AS seats FROM customers;
-- ===
-- 035
SELECT id, extra_json #>> '{shipping,country}' AS ship_country FROM orders;
-- ===
-- 036
SELECT id, extra_json #> '{shipping}' AS shipping_obj FROM orders WHERE extra_json @> '{"priority": true}'::jsonb;
-- ===
-- 037
SELECT id FROM customers WHERE metadata_json ? 'plan' AND metadata_json ?| ARRAY['plan', 'tier'];
-- ===
-- 038
SELECT id FROM customers WHERE metadata_json ?& ARRAY['plan'];
-- ===
-- 039
SELECT id FROM customers WHERE '{"tier": "pro"}'::jsonb <@ metadata_json;
-- ===
-- 040
SELECT id, JSONB_TYPEOF(metadata_json) AS kind FROM customers;
-- ===
-- 041
SELECT c.id, kv.key, kv.value FROM customers c, LATERAL JSONB_EACH_TEXT(c.metadata_json) AS kv;
-- ===
-- 042
SELECT o.id, elem.value FROM orders o, LATERAL JSONB_ARRAY_ELEMENTS_TEXT(COALESCE(o.extra_json->'tags', '[]'::jsonb)) AS elem;
-- ===
-- 043
SELECT c.id, k.key FROM customers c, LATERAL JSONB_OBJECT_KEYS(c.metadata_json) AS k(key);
-- ===
-- 044
SELECT JSONB_BUILD_OBJECT('customer_id', id, 'country', country) AS doc FROM customers LIMIT 10;
-- ===
-- 045
SELECT country, JSONB_AGG(name ORDER BY name) AS customer_names FROM customers GROUP BY country;
-- ===
-- 046
SELECT id FROM customers WHERE metadata_json @@ '$.plan == "pro"';
-- ===
-- 047
SELECT id FROM customers WHERE metadata_json @? '$.limits.seats';
-- ===
-- 048
WITH paid_orders AS (SELECT id, customer_id, total_cents FROM orders WHERE status = 'paid') SELECT c.country, SUM(po.total_cents) AS paid_rev FROM paid_orders po JOIN customers c ON po.customer_id = c.id GROUP BY c.country;
-- ===
-- 049
WITH cust_totals AS (SELECT customer_id, SUM(total_cents) AS total_spend FROM orders GROUP BY customer_id), ranked AS (SELECT customer_id, total_spend, RANK() OVER (ORDER BY total_spend DESC) AS rnk FROM cust_totals) SELECT * FROM ranked WHERE rnk <= 10;
-- ===
-- 050
WITH RECURSIVE nums AS (SELECT 1 AS n UNION ALL SELECT n + 1 FROM nums WHERE n < 10) SELECT n FROM nums;
-- ===
-- 051
WITH mat AS MATERIALIZED (SELECT customer_id, COUNT(*) AS cnt FROM orders GROUP BY customer_id) SELECT * FROM mat WHERE cnt > 0;
-- ===
-- 052
WITH non_mat AS NOT MATERIALIZED (SELECT id, status FROM orders) SELECT status, COUNT(*) FROM non_mat GROUP BY status;
-- ===
-- 053
WITH tiers(tier_name, min_cents) AS (VALUES ('gold', 10000), ('silver', 1000)) SELECT o.id, t.tier_name FROM orders o JOIN tiers t ON o.total_cents >= t.min_cents;
-- ===
-- 054
SELECT id, name FROM customers WHERE EXISTS (SELECT 1 FROM orders o WHERE o.customer_id = customers.id AND o.status = 'paid');
-- ===
-- 055
SELECT id, name FROM customers WHERE NOT EXISTS (SELECT 1 FROM orders o WHERE o.customer_id = customers.id AND o.status = 'refunded');
-- ===
-- 056
SELECT id, total_cents FROM orders WHERE customer_id IN (SELECT id FROM customers WHERE country = 'US');
-- ===
-- 057
SELECT id, total_cents FROM orders WHERE total_cents > (SELECT AVG(total_cents) FROM orders);
-- ===
-- 058
SELECT c.id, sub.order_cnt FROM customers c LEFT JOIN LATERAL (SELECT COUNT(*) AS order_cnt FROM orders o WHERE o.customer_id = c.id) sub ON TRUE;
-- ===
-- 059
SELECT id, name FROM customers UNION SELECT id, sku FROM products;
-- ===
-- 060
SELECT customer_id FROM orders WHERE status = 'paid' UNION ALL SELECT customer_id FROM events WHERE event_type = 'checkout';
-- ===
-- 061
SELECT customer_id FROM orders INTERSECT SELECT customer_id FROM events;
-- ===
-- 062
SELECT id FROM customers EXCEPT SELECT customer_id FROM orders;
-- ===
-- 063
SELECT country, segment, COUNT(*) AS cnt FROM customers GROUP BY GROUPING SETS ((country, segment), (country), ());
-- ===
-- 064
SELECT country, segment, COUNT(*) AS cnt FROM customers GROUP BY ROLLUP (country, segment);
-- ===
-- 065
SELECT country, segment, COUNT(*) AS cnt FROM customers GROUP BY CUBE (country, segment);
-- ===
-- 066
SELECT country, segment, GROUPING(country, segment) AS grp_mask, COUNT(*) AS cnt FROM customers GROUP BY CUBE (country, segment);
-- ===
-- 067
SELECT g.n FROM GENERATE_SERIES(1, 5) AS g(n);
-- ===
-- 068
SELECT u.val FROM UNNEST(ARRAY['a', 'b', 'c']) WITH ORDINALITY AS u(val, ord);
-- ===
-- 069
SELECT id, LOWER(TRIM(BOTH ' ' FROM name)) AS clean_name, LENGTH(email) AS email_len FROM customers;
-- ===
-- 070
SELECT id, SUBSTRING(sku FROM 1 FOR 3) AS sku_prefix, POSITION('-' IN sku) AS dash_pos FROM products;
-- ===
-- 071
SELECT id, OVERLAY(sku PLACING 'XX' FROM 1 FOR 2) AS masked_sku FROM products;
-- ===
-- 072
SELECT id, UPPER(LEFT(country, 2)) AS iso2, RIGHT(email, 11) AS domain_tail FROM customers;
-- ===
-- 073
SELECT id, SPLIT_PART(email, '@', 2) AS email_domain FROM customers;
-- ===
-- 074
SELECT id, REGEXP_REPLACE(sku, '[^A-Za-z0-9]', '-', 'g') AS clean_sku FROM products;
-- ===
-- 075
SELECT id, ROUND(total_cents / 100.0, 2) AS dollars, CEIL(total_cents / 100.0) AS ceil_dollars, FLOOR(total_cents / 100.0) AS floor_dollars FROM orders;
-- ===
-- 076
SELECT id, ABS(total_cents - discount_cents) AS abs_net, GREATEST(total_cents, 0) AS non_neg, LEAST(discount_cents, total_cents) AS capped_disc FROM orders;
-- ===
-- 077
SELECT id, POWER(2, 3) AS p, SQRT(16) AS s, MOD(id, 5) AS m FROM customers LIMIT 5;
-- ===
-- 078
SELECT metric_date, country, revenue_cents, AVG(revenue_cents) OVER (PARTITION BY country ORDER BY metric_date ROWS BETWEEN 6 PRECEDING AND CURRENT ROW) AS ma7_revenue FROM daily_metrics;
-- ===
-- 079
SELECT metric_date, SUM(revenue_cents) AS day_rev, SUM(SUM(revenue_cents)) OVER (ORDER BY metric_date) AS cum_rev FROM daily_metrics GROUP BY metric_date ORDER BY metric_date;
-- ===
-- 080
SELECT metric_date, country, revenue_cents, revenue_cents::float / NULLIF(SUM(revenue_cents) OVER (PARTITION BY metric_date), 0) AS country_share FROM daily_metrics;
-- ===
-- 081
SELECT id, CAST(total_cents AS NUMERIC(12, 2)) / 100 AS amount FROM orders;
-- ===
-- 082
SELECT id, DATE '2026-01-01' AS epoch_start, TIMESTAMP '2026-01-01 00:00:00' AS ts_start FROM orders LIMIT 1;
-- ===
-- 083
SELECT id FROM orders WHERE ordered_at >= NOW() - INTERVAL '30 days';
-- ===
-- 084
SELECT id, TO_CHAR(ordered_at, 'YYYY-MM-DD') AS day_str FROM orders LIMIT 10;
-- ===
-- 085
SELECT CURRENT_DATE AS today, CURRENT_TIMESTAMP AS now_ts;
-- ===
-- 086
SELECT id, MD5(email) AS email_hash FROM customers;
-- ===
-- 087
SELECT COUNT(DISTINCT customer_id) AS unique_buyers, COUNT(*) AS total_orders FROM orders;
-- ===
-- 088
SELECT BOOL_AND(total_cents >= 0) AS all_non_negative, BOOL_OR(discount_cents > 0) AS any_discounted FROM orders;
-- ===
-- 089
SELECT STDDEV_POP(total_cents) AS std_pop, VAR_SAMP(total_cents) AS var_samp FROM orders;
-- ===
-- 090
SELECT CORR(orders_count::float, revenue_cents::float) AS orders_rev_corr FROM daily_metrics;
-- ===
-- 091
SELECT id, (ARRAY[10, 20, 30])[1] AS first_elem, (ARRAY[10, 20, 30])[1:2] AS slice_elems FROM customers LIMIT 3;
-- ===
-- 092
SELECT id FROM orders WHERE status = ANY(ARRAY['paid', 'shipped']);
-- ===
-- 093
SELECT id FROM orders WHERE total_cents >= ALL(ARRAY[100, 200]);
-- ===
-- 094
SELECT orders.id, ordered_at IS DISTINCT FROM NULL AS has_date, segment IS NOT DISTINCT FROM 'enterprise' AS is_ent FROM customers JOIN orders ON orders.customer_id = customers.id;
-- ===
-- 095
SELECT id, metadata_json IS JSON OBJECT AS is_obj FROM customers;
-- ===
-- 096
SELECT o.id, o.total_cents FROM ONLY orders o ORDER BY o.id FETCH FIRST 5 ROWS ONLY;
-- ===
-- 097
SELECT o.id, c.name FROM orders o NATURAL JOIN (SELECT id AS customer_id, name FROM customers) c;
-- ===
-- 098
SELECT a.id AS cust_a, b.id AS cust_b FROM customers a CROSS JOIN customers b WHERE a.id < b.id;
-- ===
-- 099
SELECT o.id, oi.quantity FROM orders o FULL OUTER JOIN order_items oi ON oi.order_id = o.id;
-- ===
-- 100
SELECT c.country, COUNT(DISTINCT o.id) AS orders_cnt, COALESCE(SUM(oi.quantity * oi.unit_price_cents), 0) AS items_rev FROM customers c LEFT JOIN orders o ON o.customer_id = c.id LEFT JOIN order_items oi ON oi.order_id = o.id GROUP BY c.country ORDER BY items_rev DESC NULLS LAST;
-- ===
-- 101
SELECT e.event_type, COUNT(*) AS cnt, COUNT(*) FILTER (WHERE e.payload_json->>'source' = 'web') AS web_cnt FROM events e GROUP BY e.event_type HAVING COUNT(*) > 0;
-- ===
-- 102
SELECT id, (SELECT COUNT(*) FROM order_items oi WHERE oi.order_id = o.id) AS line_items FROM orders o ORDER BY line_items DESC, id ASC;
-- ===
-- 103
SELECT p.id, p.sku, COALESCE(SUM(oi.quantity), 0) AS units_sold FROM products p LEFT JOIN order_items oi ON oi.product_id = p.id GROUP BY p.id, p.sku;
-- ===
-- 104
SELECT id, name FROM customers WHERE (country, segment) IN (('US', 'enterprise'), ('VN', 'startup'));
-- ===
-- 105
SELECT id, name FROM customers WHERE id BETWEEN 1 AND 100 ORDER BY id OFFSET 0 ROWS FETCH NEXT 10 ROWS ONLY;
