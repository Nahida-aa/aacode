//! 客户端登记表：列出与撤销（R4）。

use aacode_contracts::{ClientRevokeRequest, ClientSummary, ResponseError};
use aacode_rpc::method::{ClientList, ClientRevoke};

use super::{Ctx, Handler};

impl Handler for ClientList {
    async fn handle(ctx: &Ctx<'_>, _request: ()) -> Result<Vec<ClientSummary>, ResponseError> {
        Ok(ctx.state.auth.clients())
    }
}

impl Handler for ClientRevoke {
    async fn handle(
        ctx: &Ctx<'_>,
        request: ClientRevokeRequest,
    ) -> Result<Vec<ClientSummary>, ResponseError> {
        // 撤销会通知该客户端的现有连接断开；其它客户端不受影响（R4）。
        ctx.state
            .auth
            .revoke(&request.client_id)
            .map_err(ResponseError::rejected)
    }
}
