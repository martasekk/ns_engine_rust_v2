//! A made-up coffee shop for trying flows: four customers and six orders built in code, and five
//! tools over them. Nothing here opens a socket or reads a file, so a test chat built on it can never
//! reach a real shop, whatever keys the environment holds.
//!
//! Each `SampleShop` owns its own copy of the data: a return requested in one test chat changes that
//! chat's copy only.
//!
//! The tools that change something (a return, a pickup) answer [`nscore::REFUSED`] when they did not
//! act, so a flow's edge can tell a refusal from a success (flow handoffs plan, H-D1); the lookups
//! answer "not found" as an ordinary answer.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use nscore::{ActionSpec, SideEffect, Tool, ToolCtx, ToolError, ToolOutput, Trust, REFUSED};

/// The tool names a `SampleShop` registers, in the order `tools()` returns them.
pub const SAMPLE_TOOL_NAMES: [&str; 5] = [
    "find_customer",
    "order_status",
    "request_return",
    "book_pickup",
    "cancel_pickup",
];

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
    /// The day a courier collects a returned order, once booked.
    pickup: Option<String>,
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
        pickup: None,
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

    /// The shop's five tools, sharing this shop's data.
    pub fn tools(&self) -> Vec<Arc<dyn Tool>> {
        [
            Op::FindCustomer,
            Op::OrderStatus,
            Op::RequestReturn,
            Op::BookPickup,
            Op::CancelPickup,
        ]
        .into_iter()
        .map(|op| Arc::new(ShopTool::new(self.clone(), op)) as Arc<dyn Tool>)
        .collect()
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
    BookPickup,
    CancelPickup,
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
            Op::BookPickup => (
                SAMPLE_TOOL_NAMES[3],
                "Book a courier to collect an order whose return is open; the email must be the one the order was placed with",
                string_props(&[number, email, ("date", "the day the courier comes, like 2026-12-05")]),
                SideEffect::Reversible,
            ),
            Op::CancelPickup => (
                SAMPLE_TOOL_NAMES[4],
                "Cancel the courier pickup booked for an order; the email must be the one the order was placed with",
                string_props(&[number, email]),
                SideEffect::Reversible,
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

/// A changing tool that did not act: the model still reads `why` (flow handoffs plan, H-D1).
fn refused(why: String) -> ToolError {
    ToolError::Failed {
        kind: REFUSED.into(),
        detail: why,
    }
}

/// The order `number` placed with `email`, or the refusal that says why there is none.
fn own_order<'a>(
    data: &'a mut ShopData,
    number: &str,
    email: &str,
    nothing: &str,
) -> Result<&'a mut Order, ToolError> {
    match data.orders.iter_mut().find(|o| same(o.number, number)) {
        None => Err(refused(format!("No order {number}; {nothing}."))),
        Some(o) if !same(o.email, email) => Err(refused(format!(
            "Order {number} was not placed with {email}; {nothing}."
        ))),
        Some(o) => Ok(o),
    }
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
    if let Some(d) = &order.pickup {
        line.push_str(&format!(", pickup booked for {d}"));
    }
    line
}

/// Answers for one call, over the shop's data. A lookup's "not found" is an answer, not an error, so
/// the model can tell the customer; a change that does not happen is a refusal (`REFUSED`), whose
/// text the model reads the same way.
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
            let o = own_order(data, number, email, "no return opened")?;
            if o.state != OrderState::Delivered {
                return Err(refused(format!(
                    "Order {number} is {}; only a delivered order can be returned.",
                    o.state.label()
                )));
            }
            o.state = OrderState::ReturnRequested;
            o.return_reason = Some(reason.to_string());
            Ok(format!(
                "Return opened for order {number}. The customer gets a made-up return label by email."
            ))
        }
        Op::BookPickup => {
            let number = arg(args, "order_number")?;
            let email = arg(args, "email")?;
            let date = arg(args, "date")?;
            let o = own_order(data, number, email, "no pickup booked")?;
            if o.state != OrderState::ReturnRequested {
                return Err(refused(format!(
                    "Order {number} is {}; a pickup is booked only once its return is open.",
                    o.state.label()
                )));
            }
            if let Some(booked) = &o.pickup {
                return Err(refused(format!(
                    "Order {number} already has a pickup booked for {booked}; cancel it first."
                )));
            }
            o.pickup = Some(date.to_string());
            Ok(format!(
                "Pickup booked for order {number} on {date}. The courier brings the return label."
            ))
        }
        Op::CancelPickup => {
            let number = arg(args, "order_number")?;
            let email = arg(args, "email")?;
            let o = own_order(data, number, email, "nothing cancelled")?;
            match o.pickup.take() {
                None => Err(refused(format!(
                    "Order {number} has no pickup booked; nothing cancelled."
                ))),
                Some(date) => Ok(format!(
                    "The pickup on {date} for order {number} is cancelled."
                )),
            }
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

    /// A call that did not act: its refusal text, after checking it is a refusal.
    async fn refusal(shop: &SampleShop, name: &str, args: serde_json::Value) -> String {
        let tools = shop.tools();
        let tool = tools.iter().find(|t| t.spec().name == name).unwrap();
        match tool.call(&args, &ctx()).await {
            Err(ToolError::Failed { kind, detail }) if kind == REFUSED => detail,
            other => panic!("{name} should have refused: {other:?}"),
        }
    }

    #[test]
    fn registers_exactly_the_sample_tools() {
        let names: Vec<String> = SampleShop::new()
            .tools()
            .iter()
            .map(|t| t.spec().name.clone())
            .collect();
        assert_eq!(names, SAMPLE_TOOL_NAMES);
    }

    #[test]
    fn only_the_return_and_the_pickup_tools_change_anything() {
        let shop = SampleShop::new();
        let effects: Vec<SideEffect> = shop.tools().iter().map(|t| t.spec().side_effect).collect();
        assert_eq!(
            effects,
            [
                SideEffect::Pure,
                SideEffect::Pure,
                SideEffect::Irreversible,
                SideEffect::Reversible,
                SideEffect::Reversible
            ]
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
        let shipped = refusal(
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
    async fn a_return_for_another_customer_s_order_is_refused() {
        let shop = SampleShop::new();
        let other = refusal(
            &shop,
            "request_return",
            serde_json::json!({"order_number": "ZR-1001", "email": "petr.dvorak@example.com", "reason": "x"}),
        )
        .await;
        assert!(other.contains("was not placed with"), "{other}");
        let none = refusal(
            &shop,
            "request_return",
            serde_json::json!({"order_number": "ZR-9999", "email": "petr.dvorak@example.com", "reason": "x"}),
        )
        .await;
        assert!(none.starts_with("No order ZR-9999"), "{none}");
    }

    #[tokio::test]
    async fn a_pickup_is_booked_once_a_return_is_open_and_can_be_cancelled() {
        let shop = SampleShop::new();
        let jana = |extra: serde_json::Value| {
            let mut args = serde_json::json!({"order_number": "ZR-1001", "email": "jana.novakova@example.com"});
            if let (Some(a), Some(e)) = (args.as_object_mut(), extra.as_object()) {
                a.extend(e.clone());
            }
            args
        };
        let early = refusal(
            &shop,
            "book_pickup",
            jana(serde_json::json!({"date": "2026-12-05"})),
        )
        .await;
        assert!(early.contains("only once its return is open"), "{early}");
        let nothing = refusal(&shop, "cancel_pickup", jana(serde_json::json!({}))).await;
        assert!(nothing.contains("no pickup booked"), "{nothing}");

        call(
            &shop,
            "request_return",
            jana(serde_json::json!({"reason": "too bitter"})),
        )
        .await;
        let booked = call(
            &shop,
            "book_pickup",
            jana(serde_json::json!({"date": "2026-12-05"})),
        )
        .await;
        assert!(
            booked.starts_with("Pickup booked for order ZR-1001 on 2026-12-05"),
            "{booked}"
        );
        let twice = refusal(
            &shop,
            "book_pickup",
            jana(serde_json::json!({"date": "2026-12-06"})),
        )
        .await;
        assert!(
            twice.contains("already has a pickup booked for 2026-12-05"),
            "{twice}"
        );
        let status = call(&shop, "order_status", jana(serde_json::json!({}))).await;
        assert!(status.ends_with("pickup booked for 2026-12-05"), "{status}");

        let cancelled = call(&shop, "cancel_pickup", jana(serde_json::json!({}))).await;
        assert_eq!(
            cancelled,
            "The pickup on 2026-12-05 for order ZR-1001 is cancelled."
        );
        let again = call(
            &shop,
            "book_pickup",
            jana(serde_json::json!({"date": "2026-12-08"})),
        )
        .await;
        assert!(again.contains("on 2026-12-08"), "{again}");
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
