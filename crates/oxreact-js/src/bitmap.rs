// SPDX-License-Identifier: MIT

use v8::{Function, FunctionCallbackArguments, Local, Object, PinScope, ReturnValue};

use crate::{
    bindings::{set, string},
    network::bytes,
};

pub(crate) fn install(scope: &mut PinScope<'_, '_>, host: Local<'_, Object>) -> Option<()> {
    let function = Function::new(scope, prepare)?;
    set(scope, host, "prepareImageBitmap", function.into())
}

fn prepare(
    scope: &mut PinScope<'_, '_>,
    args: FunctionCallbackArguments<'_>,
    mut result: ReturnValue<'_>,
) {
    let url = (|| {
        let request = string(scope, args.get(1))?;
        let url = oxreact_assets::prepare_image_bitmap(bytes(args.get(0))?, &request)?;
        v8::String::new(scope, &url)
    })();
    result.set(
        url.map(v8::Local::<v8::Value>::from)
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}
