import { Body, Controller, Delete, Get, HttpCode, Inject, Param, Post, Put, Query, Req, Res } from '@nestjs/common';
import { RouteConfig } from '@nestjs/platform-fastify';
import {
  ApiBody, ApiConsumes, ApiCreatedResponse, ApiDefaultResponse, ApiHeader, ApiNoContentResponse,
  ApiOkResponse, ApiOperation, ApiParam, ApiProduces, ApiQuery, ApiTags,
} from '@nestjs/swagger';
import type { FastifyReply } from 'fastify';
import type { Readable } from 'node:stream';
import { CenterErrorResponse } from '../contracts/error.js';
import {
  PackageCurrent, PackageUploadResult, PluginDescriptionInput, PluginDetail, PluginDistributionInput,
  PluginGcResult, PluginPreflightReport, PluginPublicationInput, PluginPublishTokenCreated,
  PluginPublishTokenCreateInput, PluginPublishTokenRecord, PluginRecord, PluginResolution,
  PluginResolveInput, PluginSubscriptionInput, PluginVersionStatusInput,
} from '../contracts/plugins.js';
import { Access } from '../security.js';
import type { AuthenticatedRequest } from '../security.js';
import { PluginService } from './service.js';
import { PluginError } from './errors.js';
import { IdentityError } from '../identity/errors.js';

function sendIconReply(reply: FastifyReply, icon: { bytes: Buffer; mime: string; sha256: string }, immutable: boolean) {
  reply.header('Content-Type', icon.mime);
  reply.header('Content-Length', icon.bytes.length);
  reply.header('ETag', `"${icon.sha256}"`);
  reply.header('X-Content-Type-Options', 'nosniff');
  reply.header('Content-Security-Policy', "default-src 'none'; sandbox");
  reply.header('Cache-Control', immutable ? 'private, max-age=31536000, immutable' : 'no-cache');
  return reply.send(icon.bytes);
}

@Controller('api')
@Access('organization')
@ApiTags('plugins')
@ApiDefaultResponse({ type: CenterErrorResponse, description: '身份、归档、存储或提交失败' })
export class PluginsController {
  constructor(@Inject(PluginService) private readonly plugins: PluginService) {}

  // ==================== 系统共享插件库（System Scope） ====================

  @Get('system/plugins')
  @Access('system')
  @ApiOperation({ operationId: 'listSystemPlugins', summary: '系统管理员读取平台共享插件库' })
  @ApiOkResponse({ type: [PluginRecord] })
  listSystem(@Req() request: AuthenticatedRequest) { return this.plugins.listSystem(request.token); }

  @Get('system/plugins/:name')
  @Access('system')
  @ApiOperation({ operationId: 'getSystemPlugin', summary: '系统管理员读取共享插件详情与 ETag' })
  @ApiParam({ name: 'name' })
  @ApiOkResponse({ type: PluginDetail, headers: {
    ETag: { description: '当前元数据与分发事实的条件写标识', schema: { type: 'string' } },
  } })
  async getSystem(@Param('name') name: string, @Req() request: AuthenticatedRequest,
    @Res({ passthrough: true }) reply: FastifyReply) {
    const result = await this.plugins.getSystem(name, request.token);
    reply.header('ETag', result.etag);
    return result.body;
  }

  @Put('system/plugins/:name')
  @Access('system')
  @ApiOperation({ operationId: 'updateSystemPlugin', summary: '以 If-Match 修改共享插件轻运营覆写' })
  @ApiParam({ name: 'name' })
  @ApiHeader({ name: 'If-Match', required: true })
  @ApiBody({ type: PluginDescriptionInput })
  @ApiOkResponse({ type: PluginDetail, headers: { ETag: { schema: { type: 'string' } } } })
  async editSystem(@Param('name') name: string, @Body() body: unknown, @Req() request: AuthenticatedRequest,
    @Res({ passthrough: true }) reply: FastifyReply) {
    const result = await this.plugins.editSystem(name, request.token, body, request.headers['if-match'], request.id);
    reply.header('ETag', result.etag);
    return result.body;
  }

  @Put('system/plugins/:name/icon')
  @Access('system')
  @RouteConfig({ pluginIconUpload: true })
  @ApiOperation({ operationId: 'uploadSystemPluginIcon', summary: '上传或替换共享插件覆写图标' })
  @ApiParam({ name: 'name' })
  @ApiHeader({ name: 'If-Match', required: true })
  @ApiConsumes('image/png', 'image/webp', 'image/svg+xml')
  @ApiBody({ schema: { type: 'string', format: 'binary' } })
  @ApiOkResponse({ type: PluginDetail, headers: { ETag: { schema: { type: 'string' } } } })
  async uploadSystemIcon(@Param('name') name: string, @Body() body: Buffer, @Req() request: AuthenticatedRequest,
    @Res({ passthrough: true }) reply: FastifyReply) {
    if (!Buffer.isBuffer(body)) throw new IdentityError(400, 'INVALID_REQUEST');
    const result = await this.plugins.uploadIcon('system', name, body, request.headers['content-type'],
      request.token, request.headers['if-match'], request.id);
    reply.header('ETag', result.etag);
    return result.body;
  }

  @Get('system/plugins/:name/icon')
  @Access('system')
  @ApiOperation({ operationId: 'getSystemPluginIcon', summary: '读取共享插件图标' })
  @ApiParam({ name: 'name' })
  @ApiQuery({ name: 'sha', required: false })
  @ApiProduces('image/png', 'image/webp', 'image/svg+xml')
  async getSystemIcon(@Param('name') name: string, @Query('sha') sha: string | undefined,
    @Req() request: AuthenticatedRequest, @Res() reply: FastifyReply) {
    const icon = await this.plugins.readIcon('system', name, request.token, sha);
    return sendIconReply(reply, icon, Boolean(sha));
  }

  @Put('system/plugins/:name/distribution')
  @Access('system')
  @ApiOperation({ operationId: 'setSystemPluginDistribution', summary: '设置共享插件的多组织分发策略' })
  @ApiParam({ name: 'name' })
  @ApiHeader({ name: 'If-Match', required: true })
  @ApiBody({ type: PluginDistributionInput })
  @ApiOkResponse({ type: PluginDetail, headers: { ETag: { schema: { type: 'string' } } } })
  async setSystemDistribution(@Param('name') name: string, @Body() body: unknown,
    @Req() request: AuthenticatedRequest, @Res({ passthrough: true }) reply: FastifyReply) {
    const result = await this.plugins.setSystemDistribution(name, request.token, body, request.headers['if-match'], request.id);
    reply.header('ETag', result.etag);
    return result.body;
  }

  @Put('system/plugins/:name/publication')
  @Access('system')
  @ApiOperation({ operationId: 'setSystemPluginPublication', summary: '上架或下架平台共享插件' })
  @ApiParam({ name: 'name' })
  @ApiHeader({ name: 'If-Match', required: true })
  @ApiBody({ type: PluginPublicationInput })
  @ApiOkResponse({ type: PluginDetail, headers: { ETag: { schema: { type: 'string' } } } })
  async setSystemPublication(@Param('name') name: string, @Body() body: unknown,
    @Req() request: AuthenticatedRequest, @Res({ passthrough: true }) reply: FastifyReply) {
    const result = await this.plugins.setSystemPublication(name, request.token, body, request.headers['if-match'], request.id);
    reply.header('ETag', result.etag);
    return result.body;
  }

  @Get('system/plugins/:name/versions/:version/preflight')
  @Access('system')
  @ApiOperation({ operationId: 'preflightSystemPluginVersion', summary: '共享插件版本发布前体检（缺平台与 Agent 影响）' })
  @ApiParam({ name: 'name' })
  @ApiParam({ name: 'version' })
  @ApiOkResponse({ type: PluginPreflightReport })
  preflightSystemVersion(@Param('name') name: string, @Param('version') version: string, @Req() request: AuthenticatedRequest) {
    return this.plugins.preflightVersion('system', name, version, request.token);
  }

  @Put('system/plugins/:name/versions/:version/status')
  @Access('system')
  @RouteConfig({ allowPublishToken: true })
  @ApiOperation({ operationId: 'setSystemPluginVersionStatus', summary: '发布草稿或撤回共享插件版本' })
  @ApiParam({ name: 'name' })
  @ApiParam({ name: 'version' })
  @ApiBody({ type: PluginVersionStatusInput })
  @ApiOkResponse({ type: PluginDetail, headers: { ETag: { schema: { type: 'string' } } } })
  async setSystemVersionStatus(@Param('name') name: string, @Param('version') version: string,
    @Body() body: unknown, @Req() request: AuthenticatedRequest, @Res({ passthrough: true }) reply: FastifyReply) {
    const result = await this.plugins.setVersionStatus('system', name, version, body, request.token, request.id);
    reply.header('ETag', result.etag);
    return result.body;
  }

  @Delete('system/plugins/:name/versions/:version')
  @Access('system')
  @ApiOperation({ operationId: 'deleteSystemPluginVersion', summary: '删除未发布或已撤回且无锁定的共享插件版本' })
  @ApiParam({ name: 'name' })
  @ApiParam({ name: 'version' })
  @ApiOkResponse({ type: PluginDetail, headers: { ETag: { schema: { type: 'string' } } } })
  async deleteSystemVersion(@Param('name') name: string, @Param('version') version: string,
    @Req() request: AuthenticatedRequest, @Res({ passthrough: true }) reply: FastifyReply) {
    const result = await this.plugins.deleteVersion('system', name, version, request.token, request.id);
    reply.header('ETag', result.etag);
    return result.body;
  }

  @Delete('system/plugins/:name')
  @Access('system')
  @HttpCode(204)
  @ApiOperation({ operationId: 'deleteSystemPlugin', summary: '删除无引用的共享插件' })
  @ApiParam({ name: 'name' })
  @ApiHeader({ name: 'If-Match', required: true })
  @ApiNoContentResponse()
  async deleteSystem(@Param('name') name: string, @Req() request: AuthenticatedRequest) {
    await this.plugins.deletePlugin('system', name, request.token, request.headers['if-match'], request.id);
  }

  @Post('system/plugins/gc')
  @Access('system')
  @HttpCode(200)
  @ApiOperation({ operationId: 'garbageCollectPlugins', summary: '触发受控孤儿包与孤儿图标存储清理' })
  @ApiOkResponse({ type: PluginGcResult })
  gc(@Req() request: AuthenticatedRequest) {
    return this.plugins.runGarbageCollection(request.token, request.id);
  }

  @Post('system/plugin-packages')
  @Access('system')
  @RouteConfig({ pluginUpload: 'system', allowPublishToken: true })
  @ApiOperation({ operationId: 'uploadSystemPluginPackage', summary: '上传平台共享插件包（支持管理员与发布凭据）' })
  @ApiQuery({ name: 'publish', required: false, description: '传 true 时校验通过后直接发布为 published' })
  @ApiConsumes('application/zip', 'application/gzip')
  @ApiBody({ schema: { type: 'string', format: 'binary' } })
  @ApiCreatedResponse({ type: PackageUploadResult })
  @ApiOkResponse({ type: PackageUploadResult })
  async uploadSystem(@Body() body: Readable, @Query('publish') publish: string | undefined,
    @Req() request: AuthenticatedRequest, @Res() reply: FastifyReply) {
    return this.handleUpload(body, request, reply, 'system', publish === 'true');
  }

  @Get('system/plugin-packages/:name/versions/:version')
  @Access('system')
  @RouteConfig({ allowPublishToken: true })
  @ApiOperation({ operationId: 'getCurrentSystemPluginPackage', summary: '核对共享插件某版本当前完整包' })
  @ApiParam({ name: 'name' })
  @ApiParam({ name: 'version' })
  @ApiOkResponse({ type: PackageCurrent })
  currentSystem(@Param('name') name: string, @Param('version') version: string, @Req() request: AuthenticatedRequest) {
    return this.plugins.current(name, version, request.token, 'system');
  }

  @Get('system/plugins/:name/versions/:version/package')
  @Access('system')
  @ApiOperation({ operationId: 'downloadSystemPluginPackage', summary: '系统管理员下载任意状态（含草稿）共享插件包验证' })
  @ApiParam({ name: 'name' })
  @ApiParam({ name: 'version' })
  @ApiHeader({ name: 'If-Match', required: true })
  @ApiProduces('application/zip', 'application/gzip')
  async downloadSystem(@Param('name') name: string, @Param('version') version: string,
    @Req() request: AuthenticatedRequest, @Res() reply: FastifyReply) {
    return this.handleDownload(name, version, request, reply, 'system');
  }

  @Get('system/plugin-publish-tokens')
  @Access('system')
  @ApiOperation({ operationId: 'listSystemPluginPublishTokens', summary: '查询系统级插件发布凭据列表' })
  @ApiOkResponse({ type: [PluginPublishTokenRecord] })
  listSystemTokens(@Req() request: AuthenticatedRequest) {
    return this.plugins.listPublishTokens('system', request.token);
  }

  @Post('system/plugin-publish-tokens')
  @Access('system')
  @ApiOperation({ operationId: 'createSystemPluginPublishToken', summary: '创建系统级受限插件发布凭据' })
  @ApiBody({ type: PluginPublishTokenCreateInput })
  @ApiCreatedResponse({ type: PluginPublishTokenCreated })
  createSystemToken(@Body() body: unknown, @Req() request: AuthenticatedRequest) {
    return this.plugins.createPublishToken('system', body, request.token, request.id);
  }

  @Delete('system/plugin-publish-tokens/:id')
  @Access('system')
  @HttpCode(204)
  @ApiOperation({ operationId: 'revokeSystemPluginPublishToken', summary: '吊销系统级插件发布凭据' })
  @ApiParam({ name: 'id' })
  @ApiNoContentResponse()
  async revokeSystemToken(@Param('id') id: string, @Req() request: AuthenticatedRequest) {
    await this.plugins.revokePublishToken('system', id, request.token, request.id);
  }

  // ==================== 组织插件管理（Organization Scope） ====================

  @Get('plugins')
  @ApiOperation({ operationId: 'listPlugins', summary: '管理员读取本组织私有插件与已授权共享插件' })
  @ApiOkResponse({ type: [PluginRecord] })
  list(@Req() request: AuthenticatedRequest) { return this.plugins.list(request.token); }

  @Get('plugins/:name')
  @ApiOperation({ operationId: 'getPlugin', summary: '管理员读取插件详情与条件写 ETag' })
  @ApiParam({ name: 'name' })
  @ApiQuery({ name: 'source', required: false, enum: ['shared', 'organization'] })
  @ApiOkResponse({ type: PluginDetail, headers: {
    ETag: { description: '当前展示与上架事实的条件写标识', schema: { type: 'string' } },
  } })
  async get(@Param('name') name: string, @Query('source') source: 'shared' | 'organization' | undefined,
    @Req() request: AuthenticatedRequest, @Res({ passthrough: true }) reply: FastifyReply) {
    const result = await this.plugins.get(name, request.token, false, source);
    reply.header('ETag', result.etag!);
    return result.body;
  }

  @Put('plugins/:name')
  @ApiOperation({ operationId: 'updatePlugin', summary: '以 If-Match 修改本组织私有插件说明与轻运营覆写' })
  @ApiParam({ name: 'name' })
  @ApiHeader({ name: 'If-Match', required: true, description: '管理详情返回的当前 ETag' })
  @ApiBody({ type: PluginDescriptionInput })
  @ApiOkResponse({ type: PluginDetail, headers: {
    ETag: { description: '更新后的条件写标识', schema: { type: 'string' } },
  } })
  async edit(@Param('name') name: string, @Body() body: unknown, @Req() request: AuthenticatedRequest,
    @Res({ passthrough: true }) reply: FastifyReply) {
    const result = await this.plugins.edit(name, request.token, body, request.headers['if-match'], request.id);
    reply.header('ETag', result.etag);
    return result.body;
  }

  @Put('plugins/:name/icon')
  @RouteConfig({ pluginIconUpload: true })
  @ApiOperation({ operationId: 'uploadPluginIcon', summary: '上传或替换本组织私有插件覆写图标' })
  @ApiParam({ name: 'name' })
  @ApiHeader({ name: 'If-Match', required: true })
  @ApiConsumes('image/png', 'image/webp', 'image/svg+xml')
  @ApiBody({ schema: { type: 'string', format: 'binary' } })
  @ApiOkResponse({ type: PluginDetail, headers: { ETag: { schema: { type: 'string' } } } })
  async uploadOrgIcon(@Param('name') name: string, @Body() body: Buffer, @Req() request: AuthenticatedRequest,
    @Res({ passthrough: true }) reply: FastifyReply) {
    if (!Buffer.isBuffer(body)) throw new IdentityError(400, 'INVALID_REQUEST');
    const result = await this.plugins.uploadIcon('organization', name, body, request.headers['content-type'],
      request.token, request.headers['if-match'], request.id);
    reply.header('ETag', result.etag);
    return result.body;
  }

  @Get('plugins/:name/icon')
  @ApiOperation({ operationId: 'getPluginIcon', summary: '组织管理员读取插件图标' })
  @ApiParam({ name: 'name' })
  @ApiQuery({ name: 'sha', required: false })
  @ApiQuery({ name: 'source', required: false, enum: ['shared', 'organization'] })
  @ApiProduces('image/png', 'image/webp', 'image/svg+xml')
  async getOrgIcon(@Param('name') name: string, @Query('sha') sha: string | undefined,
    @Query('source') source: 'shared' | 'organization' | undefined,
    @Req() request: AuthenticatedRequest, @Res() reply: FastifyReply) {
    const icon = await this.plugins.readIcon('organization', name, request.token, sha, source);
    return sendIconReply(reply, icon, Boolean(sha));
  }

  @Put('plugins/:name/subscription')
  @ApiOperation({ operationId: 'updatePluginSubscription', summary: '组织管理员配置共享插件的启停、版本锁定与轻运营项' })
  @ApiParam({ name: 'name' })
  @ApiHeader({ name: 'If-Match', required: true })
  @ApiBody({ type: PluginSubscriptionInput })
  @ApiOkResponse({ type: PluginDetail, headers: { ETag: { schema: { type: 'string' } } } })
  async updateSubscription(@Param('name') name: string, @Body() body: unknown,
    @Req() request: AuthenticatedRequest, @Res({ passthrough: true }) reply: FastifyReply) {
    const result = await this.plugins.updateSubscription(name, request.token, body, request.headers['if-match'], request.id);
    reply.header('ETag', result.etag);
    return result.body;
  }

  @Put('plugins/:name/subscription/icon')
  @RouteConfig({ pluginIconUpload: true })
  @ApiOperation({ operationId: 'uploadPluginSubscriptionIcon', summary: '组织管理员上传共享插件的本组织覆写图标' })
  @ApiParam({ name: 'name' })
  @ApiHeader({ name: 'If-Match', required: true })
  @ApiConsumes('image/png', 'image/webp', 'image/svg+xml')
  @ApiBody({ schema: { type: 'string', format: 'binary' } })
  @ApiOkResponse({ type: PluginDetail, headers: { ETag: { schema: { type: 'string' } } } })
  async uploadSubscriptionIcon(@Param('name') name: string, @Body() body: Buffer, @Req() request: AuthenticatedRequest,
    @Res({ passthrough: true }) reply: FastifyReply) {
    if (!Buffer.isBuffer(body)) throw new IdentityError(400, 'INVALID_REQUEST');
    const result = await this.plugins.uploadSubscriptionIcon(name, body, request.headers['content-type'],
      request.token, request.headers['if-match'], request.id);
    reply.header('ETag', result.etag);
    return result.body;
  }

  @Put('plugins/:name/publication')
  @ApiOperation({ operationId: 'setPluginPublication', summary: '以 If-Match 上架或下架本组织私有插件' })
  @ApiParam({ name: 'name' })
  @ApiHeader({ name: 'If-Match', required: true, description: '管理详情返回的当前 ETag' })
  @ApiBody({ type: PluginPublicationInput })
  @ApiOkResponse({ type: PluginDetail, headers: {
    ETag: { description: '更新后的条件写标识', schema: { type: 'string' } },
  } })
  async publication(@Param('name') name: string, @Body() body: unknown, @Req() request: AuthenticatedRequest,
    @Res({ passthrough: true }) reply: FastifyReply) {
    const result = await this.plugins.setPublication(name, request.token, body,
      request.headers['if-match'], request.id);
    reply.header('ETag', result.etag);
    return result.body;
  }

  @Get('plugins/:name/versions/:version/preflight')
  @ApiOperation({ operationId: 'preflightPluginVersion', summary: '本组织私有插件版本发布前体检' })
  @ApiParam({ name: 'name' })
  @ApiParam({ name: 'version' })
  @ApiOkResponse({ type: PluginPreflightReport })
  preflightOrgVersion(@Param('name') name: string, @Param('version') version: string, @Req() request: AuthenticatedRequest) {
    return this.plugins.preflightVersion('organization', name, version, request.token);
  }

  @Put('plugins/:name/versions/:version/status')
  @RouteConfig({ allowPublishToken: true })
  @ApiOperation({ operationId: 'setPluginVersionStatus', summary: '发布草稿或撤回本组织私有插件版本' })
  @ApiParam({ name: 'name' })
  @ApiParam({ name: 'version' })
  @ApiBody({ type: PluginVersionStatusInput })
  @ApiOkResponse({ type: PluginDetail, headers: { ETag: { schema: { type: 'string' } } } })
  async setOrgVersionStatus(@Param('name') name: string, @Param('version') version: string,
    @Body() body: unknown, @Req() request: AuthenticatedRequest, @Res({ passthrough: true }) reply: FastifyReply) {
    const result = await this.plugins.setVersionStatus('organization', name, version, body, request.token, request.id);
    reply.header('ETag', result.etag);
    return result.body;
  }

  @Delete('plugins/:name/versions/:version')
  @ApiOperation({ operationId: 'deletePluginVersion', summary: '删除未发布或已撤回的本组织私有插件版本' })
  @ApiParam({ name: 'name' })
  @ApiParam({ name: 'version' })
  @ApiOkResponse({ type: PluginDetail, headers: { ETag: { schema: { type: 'string' } } } })
  async deleteOrgVersion(@Param('name') name: string, @Param('version') version: string,
    @Req() request: AuthenticatedRequest, @Res({ passthrough: true }) reply: FastifyReply) {
    const result = await this.plugins.deleteVersion('organization', name, version, request.token, request.id);
    reply.header('ETag', result.etag);
    return result.body;
  }

  @Delete('plugins/:name')
  @HttpCode(204)
  @ApiOperation({ operationId: 'deletePlugin', summary: '删除本组织私有插件' })
  @ApiParam({ name: 'name' })
  @ApiHeader({ name: 'If-Match', required: true })
  @ApiNoContentResponse()
  async deleteOrg(@Param('name') name: string, @Req() request: AuthenticatedRequest) {
    await this.plugins.deletePlugin('organization', name, request.token, request.headers['if-match'], request.id);
  }

  @Get('plugins/:name/versions/:version/package')
  @ApiOperation({ operationId: 'downloadOrgPluginPackage', summary: '组织管理员下载本组织私有包或已授权共享包验证' })
  @ApiParam({ name: 'name' })
  @ApiParam({ name: 'version' })
  @ApiQuery({ name: 'source', required: false, enum: ['shared', 'organization'] })
  @ApiHeader({ name: 'If-Match', required: true })
  @ApiProduces('application/zip', 'application/gzip')
  async downloadOrg(@Param('name') name: string, @Param('version') version: string,
    @Query('source') source: 'shared' | 'organization' | undefined,
    @Req() request: AuthenticatedRequest, @Res() reply: FastifyReply) {
    return this.handleDownload(name, version, request, reply, 'organization', source);
  }

  @Post('plugin-packages')
  @RouteConfig({ pluginUpload: 'organization', allowPublishToken: true })
  @ApiOperation({ operationId: 'uploadPluginPackage', summary: '上传或替换一个本组织私有插件版本包' })
  @ApiQuery({ name: 'publish', required: false, description: '传 true 时校验通过后直接发布为 published' })
  @ApiConsumes('application/zip', 'application/gzip')
  @ApiBody({ schema: { type: 'string', format: 'binary' } })
  @ApiCreatedResponse({ type: PackageUploadResult })
  @ApiOkResponse({ type: PackageUploadResult })
  async upload(@Body() body: Readable, @Query('publish') publish: string | undefined,
    @Req() request: AuthenticatedRequest, @Res() reply: FastifyReply) {
    return this.handleUpload(body, request, reply, 'organization', publish === 'true');
  }

  @Get('plugin-packages/:name/versions/:version')
  @RouteConfig({ allowPublishToken: true })
  @ApiOperation({ operationId: 'getCurrentPluginPackage', summary: '核对某版本当前完整包' })
  @ApiParam({ name: 'name' })
  @ApiParam({ name: 'version' })
  @ApiOkResponse({ type: PackageCurrent })
  current(@Param('name') name: string, @Param('version') version: string, @Req() request: AuthenticatedRequest) {
    return this.plugins.current(name, version, request.token, 'organization');
  }

  @Get('plugin-publish-tokens')
  @ApiOperation({ operationId: 'listPluginPublishTokens', summary: '查询本组织插件发布凭据列表' })
  @ApiOkResponse({ type: [PluginPublishTokenRecord] })
  listOrgTokens(@Req() request: AuthenticatedRequest) {
    return this.plugins.listPublishTokens('organization', request.token);
  }

  @Post('plugin-publish-tokens')
  @ApiOperation({ operationId: 'createPluginPublishToken', summary: '创建本组织受限插件发布凭据' })
  @ApiBody({ type: PluginPublishTokenCreateInput })
  @ApiCreatedResponse({ type: PluginPublishTokenCreated })
  createOrgToken(@Body() body: unknown, @Req() request: AuthenticatedRequest) {
    return this.plugins.createPublishToken('organization', body, request.token, request.id);
  }

  @Delete('plugin-publish-tokens/:id')
  @HttpCode(204)
  @ApiOperation({ operationId: 'revokePluginPublishToken', summary: '吊销本组织插件发布凭据' })
  @ApiParam({ name: 'id' })
  @ApiNoContentResponse()
  async revokeOrgToken(@Param('id') id: string, @Req() request: AuthenticatedRequest) {
    await this.plugins.revokePublishToken('organization', id, request.token, request.id);
  }

  // ==================== 成员运行时目录与下载（Member Scope） ====================

  @Get('runtime/plugins')
  @Access('member')
  @ApiOperation({ operationId: 'listRuntimePlugins', summary: '读取当前组织合并后的在架插件目录' })
  @ApiOkResponse({ type: [PluginRecord] })
  runtimeList(@Req() request: AuthenticatedRequest) { return this.plugins.list(request.token, true); }

  @Get('runtime/plugins/:name')
  @Access('member')
  @ApiOperation({ operationId: 'getRuntimePlugin', summary: '读取插件发布状态与在架版本' })
  @ApiParam({ name: 'name' })
  @ApiOkResponse({ type: PluginRecord })
  async runtimeGet(@Param('name') name: string, @Req() request: AuthenticatedRequest) {
    return (await this.plugins.get(name, request.token, true)).body;
  }

  @Get('runtime/plugins/:name/icon')
  @Access('member')
  @ApiOperation({ operationId: 'getRuntimePluginIcon', summary: '读取当前组织在架插件图标' })
  @ApiParam({ name: 'name' })
  @ApiQuery({ name: 'sha', required: false })
  @ApiProduces('image/png', 'image/webp', 'image/svg+xml')
  async runtimeIcon(@Param('name') name: string, @Query('sha') sha: string | undefined,
    @Req() request: AuthenticatedRequest, @Res() reply: FastifyReply) {
    const icon = await this.plugins.readIcon('member', name, request.token, sha);
    return sendIconReply(reply, icon, Boolean(sha));
  }

  @Post('runtime/plugins/:name/resolve')
  @HttpCode(200)
  @Access('member')
  @RouteConfig({ pluginResolve: true })
  @ApiOperation({ operationId: 'resolveRuntimePlugin', summary: '按平台、Host 和能力选择当前完整包' })
  @ApiParam({ name: 'name' })
  @ApiBody({ type: PluginResolveInput })
  @ApiOkResponse({ type: PluginResolution })
  resolve(@Param('name') name: string, @Body() body: unknown, @Req() request: AuthenticatedRequest) {
    return this.plugins.resolve(name, request.token, body);
  }

  @Get('runtime/plugins/:name/versions/:version/package')
  @Access('member')
  @ApiOperation({ operationId: 'downloadRuntimePluginPackage', summary: '带当前 SHA 条件下载完整原包' })
  @ApiParam({ name: 'name' })
  @ApiParam({ name: 'version' })
  @ApiHeader({ name: 'If-Match', required: true, description: '版本当前 SHA 的带引号 ETag' })
  @ApiProduces('application/zip', 'application/gzip')
  @ApiOkResponse({ schema: { type: 'string', format: 'binary' }, headers: {
    'Content-Length': { description: '原包字节数', schema: { type: 'integer' } },
    ETag: { description: '当前原包 SHA 的条件标识', schema: { type: 'string' } },
    'X-Plugin-SHA256': { description: '原包 SHA-256', schema: { type: 'string' } },
  } })
  async download(@Param('name') name: string, @Param('version') version: string,
    @Req() request: AuthenticatedRequest, @Res() reply: FastifyReply) {
    return this.handleDownload(name, version, request, reply);
  }

  private async handleUpload(
    body: Readable,
    request: AuthenticatedRequest,
    reply: FastifyReply,
    scope: 'system' | 'organization',
    autoPublish: boolean,
  ) {
    if (!body || typeof body[Symbol.asyncIterator] !== 'function') throw new IdentityError(400, 'INVALID_REQUEST');
    const format = request.headers['content-type'] === 'application/zip' ? 'zip' : 'tar_gzip';
    const client = new AbortController();
    // 连接断开只取消尚未提交的工作；若提交已完成但回包丢失，调用方须查询当前 SHA。
    const disconnect = () => { if (!reply.raw.writableFinished)
      client.abort(new PluginError(499, 'PACKAGE_CANCELLED')); };
    const received = () => request.raw.socket.setTimeout(0);
    reply.raw.once('close', disconnect);
    request.raw.once('end', received);
    try {
      const result = await this.plugins.upload(body, format, request.token, request.id,
        client.signal, { scope, autoPublish });
      return reply.status(result.result === 'created' ? 201 : 200).send(result);
    } finally {
      reply.raw.off('close', disconnect);
      request.raw.off('end', received);
    }
  }

  private async handleDownload(
    name: string,
    version: string,
    request: AuthenticatedRequest,
    reply: FastifyReply,
    adminScope?: 'system' | 'organization',
    requestedSource?: 'shared' | 'organization',
  ) {
    if (request.headers.range) throw new IdentityError(400, 'INVALID_REQUEST');
    const selected = await this.plugins.download(name, version, request.token, request.headers['if-match'], adminScope, requestedSource);
    const sha = selected.package.sha256;
    reply.header('Content-Type', selected.package.archive_format === 'zip' ? 'application/zip' : 'application/gzip');
    reply.header('Content-Length', selected.package.size_bytes);
    reply.header('ETag', `"${sha}"`);
    reply.header('X-Plugin-SHA256', sha);
    reply.header('Content-Disposition', `attachment; filename="${name}-${version}.${selected.package.archive_format === 'zip' ? 'zip' : 'tar.gz'}"`);
    reply.raw.once('close', () => selected.stream.destroy());
    return reply.send(selected.stream);
  }
}
