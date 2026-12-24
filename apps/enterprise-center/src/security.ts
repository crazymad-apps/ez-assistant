import { SetMetadata } from '@nestjs/common';
import type { CanActivate, ExecutionContext } from '@nestjs/common';
import { Reflector } from '@nestjs/core';
import type { FastifyRequest } from 'fastify';
import type { IdentityResponse } from './contracts/identity.js';
import { IdentityError } from './identity/errors.js';
import { isSystemAdmin } from './identity/service.js';
import type { IdentityService } from './identity/service.js';

type Policy = { mode: 'public' | 'optional' | 'account' | 'system' | 'organization' | 'member' | 'scoped-admin'; action?: string };
const accessPolicy = Symbol('access-policy');

/** 未显式声明权限的入口拒绝访问；optional 用于无效 Token 也能幂等退出。 */
export const Access = (mode: Policy['mode'], action?: string) =>
  SetMetadata(accessPolicy, { mode, action } satisfies Policy);

export type AuthenticatedRequest = FastifyRequest & { token?: string; identity?: IdentityResponse; isPublishToken?: boolean };

export type RouteSecurityConfig = {
  pluginUpload?: boolean | 'organization' | 'system';
  pluginIconUpload?: boolean;
  desktopReleaseUpload?: boolean;
  allowPublishToken?: boolean;
};

/** Nest 管理接口和 raw 模型路由共用格式与 Bearer 提取；凭据用途由各自身份入口校验。 */
export function requestCredential(
  request: FastifyRequest,
  pluginUpload = false,
  desktopReleaseUpload = false,
  pluginIconUpload = false,
): string | undefined {
  // 仅带明确上传路由标记的请求可使用归档或图片类型，其余管理写入仍只接受 JSON。
  if (['POST', 'PUT', 'PATCH'].includes(request.method)) {
    const contentType = request.headers['content-type'] ?? '';
    const allowed = desktopReleaseUpload
      ? /^multipart\/form-data(?:\s*;|$)/i.test(contentType)
      : pluginUpload
        ? /^(application\/zip|application\/gzip)$/i.test(contentType)
        : pluginIconUpload
          ? /^(image\/png|image\/webp|image\/svg\+xml)(?:\s*;|$)/i.test(contentType)
          : /^application\/json(?:\s*;|$)/i.test(contentType);
    if (!allowed) throw new IdentityError(400, 'INVALID_REQUEST');
  }
  return /^Bearer ([^\s]+)$/i.exec(request.headers.authorization ?? '')?.[1];
}

/** 全局安全入口，不从 Cookie/URL 读取身份，不把通用鉴权分散到业务 Controller。 */
export class HttpSecurity implements CanActivate {
  private readonly reflector = new Reflector();

  constructor(private readonly identity: IdentityService) {}

  async canActivate(context: ExecutionContext): Promise<boolean> {
    const policy = this.reflector.getAllAndOverride<Policy>(accessPolicy, [context.getHandler(), context.getClass()]);
    const request = context.switchToHttp().getRequest<AuthenticatedRequest>();

    const check = async () => {
      const routeConfig = request.routeOptions?.config as RouteSecurityConfig | undefined;
      const pluginUpload = Boolean(routeConfig?.pluginUpload);
      const pluginIconUpload = routeConfig?.pluginIconUpload === true;
      const desktopUpload = routeConfig?.desktopReleaseUpload === true;
      request.token = requestCredential(request, pluginUpload, desktopUpload, pluginIconUpload);
      if (policy?.mode === 'public' || policy?.mode === 'optional') return true;
      const mode = policy?.mode;
      if (!mode)
        throw new IdentityError(403, 'BUSINESS_UNAVAILABLE');
      // 仅对显式声明 allowPublishToken 的插件发布路由放行 mpt_ 前缀凭据进入服务层强作用域校验；
      // 其余任何接口遇到 mpt_ 都会被 identity.me() 拒绝。
      if (routeConfig?.allowPublishToken && request.token?.startsWith('mpt_')) {
        request.isPublishToken = true;
        return true;
      }
      request.identity = await this.identity.me(request.token);
      const { user, scope } = request.identity;
      if (mode === 'system' && (scope.kind !== 'system' || !isSystemAdmin(user)))
        throw new IdentityError(403, 'ADMIN_REQUIRED');
      if (mode === 'organization' && (scope.kind !== 'organization' || !scope.can_manage))
        throw new IdentityError(403, 'SCOPE_DENIED');
      if (mode === 'member' && (scope.kind !== 'organization' || !scope.member_role))
        throw new IdentityError(403, 'SCOPE_DENIED');
      if (mode === 'scoped-admin' && !scope.can_manage)
        throw new IdentityError(403, 'SCOPE_DENIED');
      return true;
    };

    // Guard 拒绝发生在 Controller 之前；沿用业务动作的脱敏失败审计，成功不在此重复记录。
    try {
      return await check();
    } catch (error) {
      if (policy?.action) await this.identity.rejection(policy.action, request.id, error, request.identity?.user.id, request.identity?.scope.organization_id);
      throw error;
    }
  }
}
