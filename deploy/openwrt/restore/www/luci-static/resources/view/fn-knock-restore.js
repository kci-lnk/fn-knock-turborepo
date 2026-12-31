'use strict';
'require view';
'require fs';
'require ui';
'require poll';

const labels = {
    idle: '等待上传 .knock 备份',
    queued: '已排队',
    checking: '正在检查架构、签名和可用空间',
    downloading: '正在下载 fn-knock',
    installing: '正在安装，LuCI 可能暂时断开',
    starting: '正在启动服务',
    pending: '等待后端与网关就绪',
    importing: '正在校验并导入配置',
    committed: '已导入配置，正在启动服务',
    ready: 'fn-knock 已就绪',
    error: '安装未完成，请检查网络、存储、架构及软件源后重试。',
    failed: '导入失败，请检查备份版本与内容，重新上传。'
};

async function command(action, ...args) {
    const result = await fs.exec('/usr/libexec/fn-knock-restore', [action, ...args]);
    if (result.code !== 0)
        throw new Error('操作失败，请检查权限和当前恢复任务。');
    return result.stdout || '';
}

return view.extend({
    handleSaveApply: null,
    handleSave: null,
    handleReset: null,

    render: function() {
        const summary = E('p', { 'role': 'status' });
        const details = E('pre', { 'style': 'white-space:pre-wrap' });
        const upload = E('button', { 'class': 'btn cbi-button', 'type': 'button' }, '上传 .knock');
        const start = E('button', { 'class': 'btn cbi-button cbi-button-action important', 'type': 'button' }, '安装并恢复');
        const cancel = E('button', { 'class': 'btn cbi-button', 'type': 'button' }, '清除待处理任务');
        let selected = '', jobId = '', busy = false, uploading = false;
        let revision = 0;
        const update = async () => {
            const current = ++revision;
            try {
                const rows = (await command('status')).trim().split('\n');
                if (current !== revision) return;
                const [phase, id, warning = '', failure] = rows.shift().split(' ');
                const warnings = warning.split(',');
                jobId = id || '';
                busy = !['idle', 'ready', 'error', 'failed'].includes(phase);
                if (busy) selected = '';
                summary.textContent = selected ? '备份已上传，请确认安装并恢复。' : labels[phase] || phase;
                const info = [];
                if (id && phase !== 'idle') info.push('任务 ' + id);
                const failures = { checking: '请重新上传备份，确认文件没有被其他页面替换，并检查可用空间、架构和助手签名。', downloading: '请检查 GitHub 连通性和下载文件完整性。', installing: '请检查软件源和依赖。', starting: '请确认敲门服务已启用并检查系统日志。' };
                if (phase === 'error' && failures[failure]) info.push(failures[failure]);
                if (warnings.includes('external')) info.push('FRP 引用的证书、密钥或其他外部文件需单独迁移。');
                if (warnings.includes('legacy')) info.push('旧备份缺少 FRP 文件，已保留现有设置。请重新导出或手动填写。');
                if (warnings.includes('component')) info.push('已请求安装 FRP 组件，请在内网穿透页面查看进度或重试。');
                const states = { disabled: '已停用', pending: '等待启动或重连', running: '进程已启动，等待连接', connected: '已连接', missing: '缺少 FRP 组件' };
                rows.forEach(row => {
                    const [instance, state] = row.split(' ');
                    if (instance && states[state]) info.push('FRP ' + instance + ' · ' + states[state]);
                });
                if (phase === 'ready') info.push('仅记录服务就绪后 3 分钟内的状态，后续请在敲门面板查看。');
                details.textContent = info.join('\n');
                details.hidden = !info.length || Boolean(selected);
                cancel.textContent = selected ? '放弃本次上传' : '清除待处理任务';
                upload.disabled = busy || uploading;
                start.disabled = busy || !selected;
                cancel.hidden = uploading || !(selected || (jobId && ['pending', 'error', 'failed', 'queued'].includes(phase)));
            } catch (_) {
                if (current !== revision) return;
                upload.disabled = start.disabled = true;
                cancel.hidden = true;
                summary.textContent = '等待 LuCI 重新连接。若会话已过期，请重新登录查看结果。';
            }
        };
        const report = err => ui.addNotification(null, E('p', {}, String(err)));
        upload.onclick = async () => {
            ++revision;
            cancel.hidden = true;
            uploading = true;
            selected = '';
            upload.disabled = start.disabled = true;
            try {
                await command('prepare');
                const file = await ui.uploadFile('/tmp/fn-knock-restore/upload.knock');
                if (!file || (file.name && !/\.knock$/i.test(file.name)) || !file.size || file.size > 134217728) {
                    await command('prepare');
                    throw new Error('请选择不超过 128 MiB 的 .knock 备份。');
                }
                if (!/^[a-f0-9]{64}$/i.test(file.sha256sum || '')) {
                    await command('prepare');
                    throw new Error('上传未返回文件校验值，请检查 LuCI 版本后重试。');
                }
                selected = file.sha256sum.toLowerCase();
            } catch (e) { if (e) report(e); }
            finally { uploading = false; await update(); }
        };
        start.onclick = async () => {
            if (!selected || busy) return;
            ++revision;
            cancel.hidden = true;
            upload.disabled = start.disabled = true;
            const digest = selected;
            selected = '';
            try { await command('start', digest); } catch (e) { report(e); }
            await update();
        };
        cancel.onclick = async () => {
            try {
                if (selected) await command('prepare');
                else if (jobId && window.confirm('确认放弃此次恢复？新装设备随后可能开放未配置的管理入口。'))
                    await command('cancel', jobId);
                selected = '';
            } catch (e) { report(e); }
            await update();
        };
        upload.disabled = start.disabled = true;
        cancel.hidden = true;
        poll.add(update, 4);
        update();
        return E('div', {}, [
            E('h2', {}, '敲门恢复助手'),
            E('p', {}, '仅上传可信来源的 .knock 备份。恢复会覆盖现有配置，并自动启动备份中已启用的 FRP 隧道。'),
            E('p', {}, '安装期间请勿断电。页面断开后可重新打开查看结果，无需重复导入。'),
            summary, details, E('div', { 'class': 'cbi-page-actions' }, [upload, ' ', start, ' ', cancel])
        ]);
    }
});
