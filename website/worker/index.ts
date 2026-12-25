import { routeApi } from "./api.ts";

export { PairingStore } from "./pairing.ts";

// 设备配对码等动态接口统一挂在 /api/* 下；其余请求回落到静态资源。
export default {
  async fetch(
    request: Request,
    env: Env,
    ctx: ExecutionContext,
  ): Promise<Response> {
    const response = await routeApi(request, (name) =>
      ctx.exports.PairingStore.getByName(name),
    );
    if (response) {
      return response;
    }
    return env.ASSETS.fetch(request);
  },
} satisfies ExportedHandler<Env>;
