//! A made-up coffee shop for trying flows: four customers and six orders built in code, and three
//! tools over them. Nothing here opens a socket or reads a file, so a test chat built on it can never
//! reach a real shop, whatever keys the environment holds.
//!
//! Each `SampleShop` owns its own copy of the data: a return requested in one test chat changes that
//! chat's copy only.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use nscore::{ActionSpec, SideEffect, Tool, ToolCtx, ToolError, ToolOutput, Trust};

/// The tool names a `SampleShop` registers, in the order `tools()` returns them.
pub const SAMPLE_TOOL_NAMES: [&str; 3] = ["find_customer", "order_status", "request_return"];

#[derive(Clone, Debug, serde::Serialize)]
struct Customer {
    email: &'static str,
    name: &'static str,
    city: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum OrderState {
    Paid,
    Shipped,
    Delivered,
    Cancelled,
    ReturnRequested,
}

impl OrderState {
    fn label(self) -> &'static str {
        match self {
            OrderState::Paid => "paid, being packed",
            OrderState::Shipped => "shipped",
            OrderState::Delivered => "delivered",
            OrderState::Cancelled => "cancelled",
            OrderState::ReturnRequested => "return requested",
        }
    }
}

#[derive(Clone, Debug, serde::Serialize)]
struct Order {
    number: &'static str,
    email: &'static str,
    placed: &'static str,
    items: &'static str,
    total_czk: u32,
    state: OrderState,
    tracking: Option<&'static str>,
    return_reason: Option<String>,
}

#[derive(Debug)]
struct ShopData {
    customers: Vec<Customer>,
    orders: Vec<Order>,
}

fn sample_data() -> ShopData {
    let order = |number, email, placed, items, total_czk, state, tracking| Order {
        number,
        email,
        placed,
        items,
        total_czk,
        state,
        tracking,
        return_reason: None,
    };
    ShopData {
        customers: vec![
            Customer {
                email: "jana.novakova@example.com",
                name: "Jana Nováková",
                city: "Brno",
            },
            Customer {
                email: "petr.dvorak@example.com",
                name: "Petr Dvořák",
                city: "Praha",
            },
            Customer {
                email: "alice.martin@example.com",
                name: "Alice Martin",
                city: "Olomouc",
            },
            Customer {
                email: "eva.horakova@example.com",
                name: "Eva Horáková",
                city: "Plzeň",
            },
        ],
        orders: vec![
            order(
                "ZR-1001",
                "jana.novakova@example.com",
                "2026-11-08",
                "2x Ethiopia Yirgacheffe 250 g",
                498,
                OrderState::Delivered,
                Some("DEMO-TRACK-1001"),
            ),
            order(
                "ZR-1002",
                "jana.novakova@example.com",
                "2026-11-27",
                "1x Colombia Huila 1 kg, 1x paper filters",
                789,
                OrderState::Shipped,
                Some("DEMO-TRACK-1002"),
            ),
            order(
                "ZR-1003",
                "petr.dvorak@example.com",
                "2026-11-30",
                "1x hand grinder, 1x Brazil Cerrado 250 g",
                1_349,
                OrderState::Paid,
                None,
            ),
            order(
                "ZR-1004",
                "petr.dvorak@example.com",
                "2026-11-15",
                "1x Kenya AA 250 g",
                259,
                OrderState::Cancelled,
                None,
            ),
            order(
                "ZR-1005",
                "alice.martin@example.com",
                "2026-11-02",
                "1x pour-over kettle",
                1_190,
                OrderState::Delivered,
                Some("DEMO-TRACK-1005"),
            ),
            Order {
                return_reason: Some("the bag arrived torn".into()),
                ..order(
                    "ZR-1006",
                    "eva.horakova@example.com",
                    "2026-11-10",
                    "3x Guatemala Antigua 250 g",
                    747,
                    OrderState::ReturnRequested,
                    Some("DEMO-TRACK-1006"),
                )
            },
        ],
    }
}

/// The made-up shop. Cheap to build; build one per test chat.
#[derive(Clone)]
pub struct SampleShop {
    // A std Mutex: every lock is taken and dropped inside one synchronous block, never across `.await`.
    data: Arc<Mutex<ShopData>>,
}

impl Default for SampleShop {
    fn default() -> Self {
        Self::new()
    }
}

impl SampleShop {
    pub fn new() -> Self {
        Self {
            data: Arc::new(Mutex::new(sample_data())),
        }
    }

    /// The shop's three tools, sharing this shop's data.
    pub fn tools(&self) -> Vec<Arc<dyn Tool>> {
        vec![
            Arc::new(ShopTool::new(self.clone(), Op::FindCustomer)),
            Arc::new(ShopTool::new(self.clone(), Op::OrderStatus)),
            Arc::new(ShopTool::new(self.clone(), Op::RequestReturn)),
        ]
    }

    /// Customers and orders as they are now, for a page to show beside the chat.
    pub fn snapshot(&self) -> serde_json::Value {
        match self.data.lock() {
            Ok(data) => serde_json::json!({
                "company": "Zrnko (made-up coffee shop)",
                "customers": data.customers,
                "orders": data.orders,
            }),
            Err(_) => serde_json::json!({ "error": "the sample shop's data is unreadable" }),
        }
    }

    fn with_data<T>(&self, f: impl FnOnce(&mut ShopData) -> T) -> Result<T, ToolError> {
        let mut data = self.data.lock().map_err(|_| ToolError::Failed {
            kind: "sample_shop".into(),
            detail: "the sample shop's data is unreadable".into(),
        })?;
        Ok(f(&mut data))
    }
}

#[derive(Clone, Copy)]
enum Op {
    FindCustomer,
    OrderStatus,
    RequestReturn,
}

struct ShopTool {
    shop: SampleShop,
    op: Op,
    spec: ActionSpec,
}

fn string_props(names: &[(&str, &str)]) -> serde_json::Value {
    let mut props = serde_json::Map::new();
    for (name, description) in names {
        props.insert(
            (*name).to_string(),
            serde_json::json!({ "type": "string", "description": description }),
        );
    }
    let required: Vec<&str> = names.iter().map(|(n, _)| *n).collect();
    serde_json::json!({ "type": "object", "properties": props, "required": required })
}

impl ShopTool {
    fn new(shop: SampleShop, op: Op) -> Self {
        let email = ("email", "the customer's email address");
        let number = ("order_number", "the order number, like ZR-1001");
        let (name, description, schema, side_effect) = match op {
            Op::FindCustomer => (
                SAMPLE_TOOL_NAMES[0],
                "Look up a customer of the shop by email: name, city and order numbers",
                string_props(&[email]),
                SideEffect::Pure,
            ),
            Op::OrderStatus => (
                SAMPLE_TOOL_NAMES[1],
                "Status, items, total and tracking of one order; the email must be the one the order was placed with",
                string_props(&[number, email]),
                SideEffect::Pure,
            ),
            Op::RequestReturn => (
                SAMPLE_TOOL_NAMES[2],
                "Open a return for a delivered order; the email must be the one the order was placed with",
                string_props(&[number, email, ("reason", "why the customer returns it")]),
                SideEffect::Irreversible,
            ),
        };
        Self {
            shop,
            op,
            spec: ActionSpec {
                name: name.into(),
                description: description.into(),
                args_schema: schema,
                side_effect,
                residual_policy: Default::default(),
                dedupe_tag: None,
            },
        }
    }
}

fn arg<'a>(args: &'a serde_json::Value, name: &str) -> Result<&'a str, ToolError> {
    args.get(name)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ToolError::Failed {
            kind: "bad_args".into(),
            detail: format!("missing {name}"),
        })
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn describe(order: &Order) -> String {
    let mut line = format!(
        "Order {} placed {}: {}, {} CZK, {}",
        order.number,
        order.placed,
        order.items,
        order.total_czk,
        order.state.label()
    );
    if let Some(t) = order.tracking {
        line.push_str(&format!(", tracking {t}"));
    }
    if let Some(r) = &order.return_reason {
        line.push_str(&format!(", return reason: {r}"));
    }
    line
}

/// Answers for one call, over the shop's data. Every "not found" is an answer, not an error, so the
/// model can tell the customer.
fn answer(op: Op, data: &mut ShopData, args: &serde_json::Value) -> Result<String, ToolError> {
    match op {
        Op::FindCustomer => {
            let email = arg(args, "email")?;
            Ok(match data.customers.iter().find(|c| same(c.email, email)) {
                None => format!("No customer with the email {email}."),
                Some(c) => {
                    let orders: Vec<&str> = data
                        .orders
                        .iter()
                        .filter(|o| same(o.email, c.email))
                        .map(|o| o.number)
                        .collect();
                    format!(
                        "{} from {}; orders: {}",
                        c.name,
                        c.city,
                        if orders.is_empty() {
                            "none".to_string()
                        } else {
                            orders.join(", ")
                        }
                    )
                }
            })
        }
        Op::OrderStatus => {
            let number = arg(args, "order_number")?;
            let email = arg(args, "email")?;
            Ok(match data.orders.iter().find(|o| same(o.number, number)) {
                None => format!("No order {number}."),
                Some(o) if !same(o.email, email) => {
                    format!(
                        "Order {number} was not placed with {email}; nothing can be said about it."
                    )
                }
                Some(o) => describe(o),
            })
        }
        Op::RequestReturn => {
            let number = arg(args, "order_number")?;
            let email = arg(args, "email")?;
            let reason = arg(args, "reason")?;
            Ok(
                match data.orders.iter_mut().find(|o| same(o.number, number)) {
                    None => format!("No order {number}."),
                    Some(o) if !same(o.email, email) => {
                        format!("Order {number} was not placed with {email}; no return opened.")
                    }
                    Some(o) if o.state != OrderState::Delivered => format!(
                        "Order {number} is {}; only a delivered order can be returned.",
                        o.state.label()
                    ),
                    Some(o) => {
                        o.state = OrderState::ReturnRequested;
                        o.return_reason = Some(reason.to_string());
                        format!(
                            "Return opened for order {number}. The customer gets a made-up return label by email."
                        )
                    }
                },
            )
        }
    }
}

#[async_trait]
impl Tool for ShopTool {
    fn spec(&self) -> &ActionSpec {
        &self.spec
    }

    async fn call(
        &self,
        args: &serde_json::Value,
        _ctx: &ToolCtx,
    ) -> Result<ToolOutput, ToolError> {
        let op = self.op;
        let summary = self.shop.with_data(|data| answer(op, data, args))??;
        Ok(ToolOutput {
            summary,
            artifact: None,
            // What a real shop's API returns is outside data, so the sample is treated the same way.
            trust: Trust::External,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nscore::SessionId;

    fn ctx() -> ToolCtx {
        ToolCtx {
            session: SessionId("s".into()),
            artifacts: None,
        }
    }

    async fn call(shop: &SampleShop, name: &str, args: serde_json::Value) -> String {
        let tools = shop.tools();
        let tool = tools.iter().find(|t| t.spec().name == name).unwrap();
        tool.call(&args, &ctx()).await.unwrap().summary
    }

    #[test]
    fn registers_exactly_the_three_sample_tools() {
        let names: Vec<String> = SampleShop::new()
            .tools()
            .iter()
            .map(|t| t.spec().name.clone())
            .collect();
        assert_eq!(names, SAMPLE_TOOL_NAMES);
    }

    #[test]
    fn only_request_return_changes_anything() {
        let shop = SampleShop::new();
        let effects: Vec<SideEffect> = shop.tools().iter().map(|t| t.spec().side_effect).collect();
        assert_eq!(
            effects,
            [SideEffect::Pure, SideEffect::Pure, SideEffect::Irreversible]
        );
    }

    #[tokio::test]
    async fn finds_a_customer_and_their_orders_by_email_in_any_case() {
        let shop = SampleShop::new();
        let out = call(
            &shop,
            "find_customer",
            serde_json::json!({"email": "Jana.Novakova@example.com"}),
        )
        .await;
        assert_eq!(out, "Jana Nováková from Brno; orders: ZR-1001, ZR-1002");
        let none = call(
            &shop,
            "find_customer",
            serde_json::json!({"email": "nobody@example.com"}),
        )
        .await;
        assert_eq!(none, "No customer with the email nobody@example.com.");
    }

    #[tokio::test]
    async fn order_status_needs_the_email_the_order_was_placed_with() {
        let shop = SampleShop::new();
        let ok = call(
            &shop,
            "order_status",
            serde_json::json!({"order_number": "zr-1002", "email": "jana.novakova@example.com"}),
        )
        .await;
        assert!(ok.contains("shipped, tracking DEMO-TRACK-1002"), "{ok}");
        let other = call(
            &shop,
            "order_status",
            serde_json::json!({"order_number": "ZR-1002", "email": "petr.dvorak@example.com"}),
        )
        .await;
        assert!(other.contains("was not placed with"), "{other}");
        assert!(!other.contains("DEMO-TRACK"), "{other}");
    }

    #[tokio::test]
    async fn a_return_opens_only_for_a_delivered_order_and_only_in_this_shop() {
        let shop = SampleShop::new();
        let shipped = call(
            &shop,
            "request_return",
            serde_json::json!({"order_number": "ZR-1002", "email": "jana.novakova@example.com", "reason": "x"}),
        )
        .await;
        assert!(shipped.contains("only a delivered order"), "{shipped}");
        let opened = call(
            &shop,
            "request_return",
            serde_json::json!({"order_number": "ZR-1001", "email": "jana.novakova@example.com", "reason": "too bitter"}),
        )
        .await;
        assert!(
            opened.starts_with("Return opened for order ZR-1001"),
            "{opened}"
        );
        let after = call(
            &shop,
            "order_status",
            serde_json::json!({"order_number": "ZR-1001", "email": "jana.novakova@example.com"}),
        )
        .await;
        assert!(
            after.contains("return requested, tracking DEMO-TRACK-1001, return reason: too bitter"),
            "{after}"
        );

        let fresh = SampleShop::new();
        let untouched = call(
            &fresh,
            "order_status",
            serde_json::json!({"order_number": "ZR-1001", "email": "jana.novakova@example.com"}),
        )
        .await;
        assert!(untouched.contains("delivered"), "{untouched}");
    }

    #[tokio::test]
    async fn a_missing_argument_is_a_tool_error() {
        let shop = SampleShop::new();
        let tools = shop.tools();
        let err = tools[1]
            .call(&serde_json::json!({"order_number": "ZR-1001"}), &ctx())
            .await
            .unwrap_err();
        assert_eq!(err.to_string(), "bad_args: missing email");
    }

    #[test]
    fn every_sample_email_is_an_example_domain() {
        let shop = SampleShop::new();
        let data = shop.data.lock().unwrap();
        assert!(data
            .customers
            .iter()
            .all(|c| c.email.ends_with("@example.com")));
        assert!(data
            .orders
            .iter()
            .all(|o| o.email.ends_with("@example.com")));
    }
}
