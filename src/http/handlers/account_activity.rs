use std::collections::BTreeMap;

use laravel::auth::{Auth, Authorizable};
use laravel::http::{IntoResponse, Json, Request, Response, StatusCode, header};
use laravel::inertia::{Inertia, props};
use laravel::prelude::Params;
use laravel::str::Uuid;
use laravel::time::civil::Date;
use laravel::validation::{ValidRequest, Validate};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::accounting::{
    AccountCommentService, AccountService, AccountTreeNode, CategoryActivityService, CategoryDateRange,
    CategorySummary, CategoryTransactionRow, ChildCategoryMonthPoint, ChildCategoryStat, build_children_tree,
    default_category_date_range,
};
use crate::http::handlers::workspaces::{current_workspace, shared_workspace_props, wants_inertia_or_html};
use crate::models::{Account, User, WorkspacePolicy, WorkspaceRole};
use crate::tenancy::with_workspace_context;

#[derive(Deserialize)]
pub struct WorkspaceCategoryParam {
    #[serde(rename = "slug")]
    pub _slug: String,
    pub id: String,
}

#[derive(Deserialize)]
pub struct WorkspaceAccountCommentParam {
    #[serde(rename = "slug")]
    pub _slug: String,
    pub id: Uuid,
    pub comment_id: Uuid,
}

#[derive(Deserialize)]
pub struct WorkspaceAccountIdParam {
    #[serde(rename = "slug")]
    pub _slug: String,
    pub id: Uuid,
}

#[derive(Deserialize, Validate)]
#[validate(authenticated)]
pub struct CreateAccountCommentPayload {
    #[validate(required, max_length(4000))]
    pub body: String,
}

fn parse_query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        if k == key && !v.is_empty() { Some(v) } else { None }
    })
}

fn parse_date_range(request: &Request, tz_name: &str) -> (Date, Date) {
    let (default_from, default_to) = default_category_date_range(tz_name);
    let query = request.uri().query().unwrap_or("");
    let parsed_from = parse_query_param(query, "from").and_then(|s| s.parse::<Date>().ok());
    let parsed_to = parse_query_param(query, "to").and_then(|s| s.parse::<Date>().ok());

    match (parsed_from, parsed_to) {
        (Some(f), Some(t)) if f <= t => (f, t),
        _ => (default_from, default_to),
    }
}

fn parse_include_children_override(request: &Request) -> Option<bool> {
    let query = request.uri().query().unwrap_or("");
    match parse_query_param(query, "include_children") {
        Some("true" | "1") => Some(true),
        Some("false" | "0") => Some(false),
        _ => None,
    }
}

pub async fn show(
    auth: Auth<User>,
    Params(params): Params<WorkspaceCategoryParam>,
    inertia: Inertia,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let is_inertia = wants_inertia_or_html(&request);
    let ws_id = current.workspace.id;
    let can_manage_coa = current.role.can_manage_coa();
    let can_comment = can_manage_coa;
    let (from, to) = parse_date_range(&request, &current.workspace.timezone);
    let date_range = CategoryDateRange {
        from: from.to_string(),
        to: to.to_string(),
    };
    let include_children_override = parse_include_children_override(&request);

    let parsed_id = Uuid::parse_str(params.id.trim()).ok();

    let Some(category_id) = parsed_id else {
        if is_inertia {
            let (ws_prop, rt_prop) = shared_workspace_props(&current);
            let page = inertia.render(
                "Accounts/CategoryDetail",
                props! {
                    workspace => ws_prop,
                    realtime => rt_prop,
                    can_manage_coa => can_manage_coa,
                    can_comment => can_comment,
                    category => Option::<Account>::None,
                    parent => Option::<Account>::None,
                    children => Vec::<AccountTreeNode>::new(),
                    date_range => date_range,
                    include_children => false,
                    summary => Option::<CategorySummary>::None,
                    transactions => Vec::<CategoryTransactionRow>::new(),
                    child_stats => BTreeMap::<String, ChildCategoryStat>::new(),
                    child_time_series => BTreeMap::<String, Vec<ChildCategoryMonthPoint>>::new(),
                    comments => Vec::<crate::accounting::AccountCommentView>::new(),
                },
            );
            return Ok((StatusCode::NOT_FOUND, page).into_response());
        }
        laravel::abort!(404, "Category not found");
    };

    struct LoadedCategoryDetail {
        category: Account,
        parent: Option<Account>,
        children: Vec<AccountTreeNode>,
        include_children: bool,
        summary: CategorySummary,
        transactions: Vec<CategoryTransactionRow>,
        child_stats: BTreeMap<String, ChildCategoryStat>,
        child_time_series: BTreeMap<String, Vec<ChildCategoryMonthPoint>>,
        comments: Vec<crate::accounting::AccountCommentView>,
    }

    let loaded: Option<LoadedCategoryDetail> =
        with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
            let all_accounts = AccountService::list(ws_id).await?;
            let Some(category) = all_accounts.iter().find(|a| a.id == category_id).cloned() else {
                return Ok(None);
            };

            let parent = category
                .parent_id
                .and_then(|pid| all_accounts.iter().find(|a| a.id == pid).cloned());
            let children = build_children_tree(category.id, &all_accounts);
            let include_children = include_children_override.unwrap_or(category.parent_id.is_none());

            let summary = CategoryActivityService::summary(ws_id, category.id, from, to, include_children).await?;
            let transactions =
                CategoryActivityService::transactions(ws_id, category.id, from, to, include_children).await?;
            let child_stats = CategoryActivityService::child_stats(ws_id, category.id, from, to).await?;
            let child_time_series = CategoryActivityService::child_time_series(ws_id, category.id, from, to).await?;
            let comments = AccountCommentService::list(ws_id, category.id).await?;

            Ok(Some(LoadedCategoryDetail {
                category,
                parent,
                children,
                include_children,
                summary,
                transactions,
                child_stats,
                child_time_series,
                comments,
            }))
        })
        .await?;

    let Some(detail) = loaded else {
        if is_inertia {
            let (ws_prop, rt_prop) = shared_workspace_props(&current);
            let page = inertia.render(
                "Accounts/CategoryDetail",
                props! {
                    workspace => ws_prop,
                    realtime => rt_prop,
                    can_manage_coa => can_manage_coa,
                    can_comment => can_comment,
                    category => Option::<Account>::None,
                    parent => Option::<Account>::None,
                    children => Vec::<AccountTreeNode>::new(),
                    date_range => date_range,
                    include_children => false,
                    summary => Option::<CategorySummary>::None,
                    transactions => Vec::<CategoryTransactionRow>::new(),
                    child_stats => BTreeMap::<String, ChildCategoryStat>::new(),
                    child_time_series => BTreeMap::<String, Vec<ChildCategoryMonthPoint>>::new(),
                    comments => Vec::<crate::accounting::AccountCommentView>::new(),
                },
            );
            return Ok((StatusCode::NOT_FOUND, page).into_response());
        }
        laravel::abort!(404, "Category not found");
    };

    if is_inertia {
        let (ws_prop, rt_prop) = shared_workspace_props(&current);
        return Ok(inertia
            .render(
                "Accounts/CategoryDetail",
                props! {
                    workspace => ws_prop,
                    realtime => rt_prop,
                    can_manage_coa => can_manage_coa,
                    can_comment => can_comment,
                    category => detail.category,
                    parent => detail.parent,
                    children => detail.children,
                    date_range => date_range,
                    include_children => detail.include_children,
                    summary => detail.summary,
                    transactions => detail.transactions,
                    child_stats => detail.child_stats,
                    child_time_series => detail.child_time_series,
                    comments => detail.comments,
                },
            )
            .into_response());
    }

    Ok(Json(json!({
        "can_manage_coa": can_manage_coa,
        "can_comment": can_comment,
        "category": detail.category,
        "parent": detail.parent,
        "children": detail.children,
        "date_range": date_range,
        "include_children": detail.include_children,
        "summary": detail.summary,
        "transactions": detail.transactions,
        "child_stats": detail.child_stats,
        "child_time_series": detail.child_time_series,
        "comments": detail.comments,
    }))
    .into_response())
}

pub async fn comments_index(
    auth: Auth<User>,
    Params(WorkspaceAccountIdParam { id, .. }): Params<WorkspaceAccountIdParam>,
    request: Request,
) -> laravel::Result<Json<Value>> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::view, &current.workspace).await?;

    let ws_id = current.workspace.id;
    let res = with_workspace_context(ws_id, Some(user.id as i64), current.role, async move |_ctx| {
        AccountCommentService::list(ws_id, id).await
    })
    .await;

    let comments = match res {
        Ok(list) => list,
        Err(err) if err.to_string().contains("not found") => laravel::abort!(404, "{err}"),
        Err(err) => laravel::abort!(422, "{err}"),
    };

    Ok(Json(json!({ "comments": comments })))
}

pub async fn comments_store(
    auth: Auth<User>,
    Params(WorkspaceAccountIdParam { id, .. }): Params<WorkspaceAccountIdParam>,
    input: ValidRequest<CreateAccountCommentPayload>,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(input.request())?;
    user.authorize(WorkspacePolicy::manage_coa, &current.workspace).await?;

    let is_inertia = input.request().headers().contains_key("x-inertia");
    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let body = input.body.clone();

    let res = with_workspace_context(ws_id, Some(actor_id), current.role, async move |_ctx| {
        AccountCommentService::create(ws_id, id, actor_id, body).await
    })
    .await;

    let comment = match res {
        Ok(c) => c,
        Err(err) if err.to_string().contains("not found") => laravel::abort!(404, "{err}"),
        Err(err) => laravel::abort!(422, "{err}"),
    };

    if is_inertia {
        let location = format!("/w/{}/accounts/category/{id}", current.workspace.slug);
        return Ok((StatusCode::SEE_OTHER, [(header::LOCATION, location)]).into_response());
    }

    Ok((StatusCode::CREATED, Json(json!({ "comment": comment }))).into_response())
}

pub async fn comments_destroy(
    auth: Auth<User>,
    Params(WorkspaceAccountCommentParam { id, comment_id, .. }): Params<WorkspaceAccountCommentParam>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user) = auth.user().await? else {
        laravel::abort!(401, "Authentication required");
    };
    let current = current_workspace(&request)?;
    user.authorize(WorkspacePolicy::manage_coa, &current.workspace).await?;

    let is_inertia = request.headers().contains_key("x-inertia");
    let ws_id = current.workspace.id;
    let actor_id = user.id as i64;
    let actor_role: WorkspaceRole = current.role;

    let res = with_workspace_context(ws_id, Some(actor_id), actor_role, async move |_ctx| {
        AccountCommentService::delete(ws_id, id, comment_id, actor_id, actor_role).await
    })
    .await;

    match res {
        Ok(()) => {}
        Err(err) if err.to_string().contains("not found") => laravel::abort!(404, "{err}"),
        Err(err) if err.to_string().contains("Forbidden") => laravel::abort!(403, "{err}"),
        Err(err) => laravel::abort!(422, "{err}"),
    }

    if is_inertia {
        let location = format!("/w/{}/accounts/category/{id}", current.workspace.slug);
        return Ok((StatusCode::SEE_OTHER, [(header::LOCATION, location)]).into_response());
    }

    Ok(Json(json!({ "deleted": true })).into_response())
}
