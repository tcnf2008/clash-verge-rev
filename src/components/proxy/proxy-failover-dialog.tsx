import {
  ArrowDownwardRounded,
  ArrowUpwardRounded,
  CheckCircleRounded,
  DeleteOutlineRounded,
  ErrorRounded,
  PlayArrowRounded,
  VerticalAlignTopRounded,
} from '@mui/icons-material'
import {
  Alert,
  Box,
  Button,
  Checkbox,
  Chip,
  Divider,
  IconButton,
  List,
  ListItem,
  ListItemButton,
  ListItemText,
  Stack,
  Switch,
  TextField,
  Tooltip,
  Typography,
} from '@mui/material'
import { useCallback, useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { BaseDialog } from '@/components/base'
import type {
  GroupFailoverPolicy,
  GroupFailoverRuntimeStatus,
} from '@/services/bindings'
import {
  getFailoverStatuses,
  getGroupFailoverPolicy,
  setGroupFailoverPolicy,
  triggerGroupFailoverCheck,
} from '@/services/cmds'
import { showNotice } from '@/services/notice-service'
import type { ProxyGroupView } from '@/types/proxy-view'
import { isValidUrl } from '@/utils/network'

interface Props {
  open: boolean
  group: ProxyGroupView | null
  onClose: () => void
  onSaved?: (groupName: string, policy: GroupFailoverPolicy) => void
}

const DEFAULT_POLICY: GroupFailoverPolicy = {
  enabled: false,
  priorityNodes: [],
  intervalSecs: 60,
  timeoutMs: 4000,
  testUrl: null,
}

export const ProxyFailoverDialog = ({
  open,
  group,
  onClose,
  onSaved,
}: Props) => {
  const { t } = useTranslation()
  const [policy, setPolicy] = useState<GroupFailoverPolicy>(DEFAULT_POLICY)
  const [savedPolicy, setSavedPolicy] =
    useState<GroupFailoverPolicy>(DEFAULT_POLICY)
  const [intervalInput, setIntervalInput] = useState(
    String(DEFAULT_POLICY.intervalSecs),
  )
  const [timeoutInput, setTimeoutInput] = useState(
    String(DEFAULT_POLICY.timeoutMs),
  )
  const [status, setStatus] = useState<GroupFailoverRuntimeStatus | null>(null)
  const [search, setSearch] = useState('')
  const [saving, setSaving] = useState(false)
  const [checking, setChecking] = useState(false)

  const memberNames = useMemo(
    () =>
      group?.members
        .filter((m) => m.kind !== 'unresolved')
        .map((m) => m.name) ?? [],
    [group],
  )

  useEffect(() => {
    if (!open || !group) return
    let cancelled = false

    setSearch('')
    setPolicy(DEFAULT_POLICY)
    setSavedPolicy(DEFAULT_POLICY)
    setIntervalInput(String(DEFAULT_POLICY.intervalSecs))
    setTimeoutInput(String(DEFAULT_POLICY.timeoutMs))
    setStatus(null)

    const load = async () => {
      try {
        const [loadedPolicy, statuses] = await Promise.all([
          getGroupFailoverPolicy(group.name),
          getFailoverStatuses(),
        ])
        if (cancelled) return
        const nextPolicy = loadedPolicy ?? DEFAULT_POLICY
        setSearch('')
        setPolicy(nextPolicy)
        setSavedPolicy(nextPolicy)
        setIntervalInput(String(nextPolicy.intervalSecs))
        setTimeoutInput(String(nextPolicy.timeoutMs))
        setStatus(
          statuses.find((item) => item.groupName === group.name) ?? null,
        )
      } catch (err) {
        if (!cancelled) {
          showNotice.error(err)
        }
      }
    }

    void load()
    return () => {
      cancelled = true
    }
  }, [open, group])

  const selectedSet = useMemo(
    () => new Set(policy.priorityNodes),
    [policy.priorityNodes],
  )

  const filteredMembers = useMemo(() => {
    const keyword = search.trim().toLowerCase()
    if (!keyword) return memberNames
    return memberNames.filter((name) => name.toLowerCase().includes(keyword))
  }, [memberNames, search])

  const toggleNode = useCallback((nodeName: string) => {
    setPolicy((prev) => {
      const exists = prev.priorityNodes.includes(nodeName)
      return {
        ...prev,
        priorityNodes: exists
          ? prev.priorityNodes.filter((n) => n !== nodeName)
          : [...prev.priorityNodes, nodeName],
      }
    })
  }, [])

  const moveNode = useCallback((index: number, targetIndex: number) => {
    setPolicy((prev) => {
      if (
        targetIndex < 0 ||
        targetIndex >= prev.priorityNodes.length ||
        index === targetIndex
      ) {
        return prev
      }
      const next = [...prev.priorityNodes]
      const [moved] = next.splice(index, 1)
      next.splice(targetIndex, 0, moved)
      return { ...prev, priorityNodes: next }
    })
  }, [])

  const hasUnsavedChanges = useMemo(() => {
    const trimmedUrl = policy.testUrl?.trim() || null
    const savedUrl = savedPolicy.testUrl?.trim() || null
    return (
      policy.enabled !== savedPolicy.enabled ||
      trimmedUrl !== savedUrl ||
      intervalInput !== String(savedPolicy.intervalSecs) ||
      timeoutInput !== String(savedPolicy.timeoutMs) ||
      policy.priorityNodes.length !== savedPolicy.priorityNodes.length ||
      policy.priorityNodes.some(
        (node, index) => node !== savedPolicy.priorityNodes[index],
      )
    )
  }, [intervalInput, policy, savedPolicy, timeoutInput])

  const handleSave = async () => {
    if (!group) return
    const trimmedUrl = policy.testUrl?.trim() || null
    if (trimmedUrl && !isValidUrl(trimmedUrl)) {
      showNotice.warning('proxies.feedback.warnings.invalidTestUrl')
      return
    }
    const parsedInterval = Number.parseInt(intervalInput, 10)
    const parsedTimeout = Number.parseInt(timeoutInput, 10)

    setSaving(true)
    try {
      const saved = await setGroupFailoverPolicy(group.name, {
        ...policy,
        intervalSecs: Math.min(
          86400,
          Math.max(10, Number.isFinite(parsedInterval) ? parsedInterval : 60),
        ),
        timeoutMs: Math.min(
          30000,
          Math.max(500, Number.isFinite(parsedTimeout) ? parsedTimeout : 4000),
        ),
        testUrl: trimmedUrl,
      })
      onSaved?.(group.name, saved)
      onClose()
    } catch (err) {
      showNotice.error(err)
    } finally {
      setSaving(false)
    }
  }

  const handleCheckNow = async () => {
    if (!group) return
    setChecking(true)
    try {
      const nextStatus = await triggerGroupFailoverCheck(group.name)
      if (nextStatus) {
        setStatus(nextStatus)
      }
    } catch (err) {
      showNotice.error(err)
    } finally {
      setChecking(false)
    }
  }

  if (!group) return null

  return (
    <BaseDialog
      open={open}
      onClose={onClose}
      onCancel={onClose}
      onOk={handleSave}
      loading={saving}
      okBtn={t('shared.actions.save')}
      cancelBtn={t('shared.actions.cancel')}
      title={
        <Box
          sx={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 2,
          }}
        >
          <Typography variant="h6" component="span" noWrap>
            {t('proxies.page.failover.title', { group: group.name })}
          </Typography>
          <Switch
            checked={policy.enabled}
            onChange={(e) =>
              setPolicy((prev) => ({ ...prev, enabled: e.target.checked }))
            }
          />
        </Box>
      }
      contentSx={{ width: { xs: '100%', sm: 540 }, pt: 1 }}
    >
      <Stack spacing={2}>
        <Alert severity="info" sx={{ py: 0.5 }}>
          {t('proxies.page.failover.description')}
        </Alert>

        {(status || policy.enabled) && (
          <Box
            sx={{
              p: 1.25,
              borderRadius: 1,
              border: 1,
              borderColor: 'divider',
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 1,
            }}
          >
            <Box sx={{ minWidth: 0 }}>
              <Stack direction="row" spacing={1} sx={{ alignItems: 'center' }}>
                {status?.healthy === true && (
                  <CheckCircleRounded fontSize="small" color="success" />
                )}
                {status?.healthy === false && (
                  <ErrorRounded fontSize="small" color="error" />
                )}
                <Typography variant="body2" noWrap sx={{ fontWeight: 600 }}>
                  {status?.activeNode || group.now || '-'}
                </Typography>
                {status?.lastDelayMs != null && (
                  <Chip
                    size="small"
                    label={`${status.lastDelayMs} ms`}
                    color="success"
                    variant="outlined"
                  />
                )}
              </Stack>
              {status?.lastMessage && (
                <Typography
                  variant="caption"
                  color="text.secondary"
                  sx={{ display: 'block' }}
                >
                  {status.lastMessage}
                </Typography>
              )}
            </Box>
            <Button
              size="small"
              variant="outlined"
              startIcon={<PlayArrowRounded />}
              disabled={checking || !policy.enabled || hasUnsavedChanges}
              onClick={handleCheckNow}
            >
              {t('proxies.page.failover.checkNow')}
            </Button>
          </Box>
        )}

        <Box>
          <Typography variant="subtitle2" sx={{ mb: 0.75 }}>
            {t('proxies.page.failover.priorityList', {
              count: policy.priorityNodes.length,
            })}
          </Typography>
          <List
            dense
            sx={{
              maxHeight: 190,
              overflow: 'auto',
              border: 1,
              borderColor: 'divider',
              borderRadius: 1,
              p: 0,
            }}
          >
            {policy.priorityNodes.length === 0 ? (
              <ListItem>
                <ListItemText
                  secondary={t('proxies.page.failover.emptyPriority')}
                />
              </ListItem>
            ) : (
              policy.priorityNodes.map((nodeName, index) => (
                <ListItem
                  key={nodeName}
                  divider={index < policy.priorityNodes.length - 1}
                  secondaryAction={
                    <Stack direction="row" spacing={0.25}>
                      <Tooltip title={t('proxies.page.failover.moveTop')}>
                        <span>
                          <IconButton
                            size="small"
                            disabled={index === 0}
                            onClick={() => moveNode(index, 0)}
                          >
                            <VerticalAlignTopRounded fontSize="small" />
                          </IconButton>
                        </span>
                      </Tooltip>
                      <IconButton
                        size="small"
                        disabled={index === 0}
                        onClick={() => moveNode(index, index - 1)}
                      >
                        <ArrowUpwardRounded fontSize="small" />
                      </IconButton>
                      <IconButton
                        size="small"
                        disabled={index === policy.priorityNodes.length - 1}
                        onClick={() => moveNode(index, index + 1)}
                      >
                        <ArrowDownwardRounded fontSize="small" />
                      </IconButton>
                      <IconButton
                        size="small"
                        onClick={() => toggleNode(nodeName)}
                      >
                        <DeleteOutlineRounded fontSize="small" />
                      </IconButton>
                    </Stack>
                  }
                >
                  <Chip
                    size="small"
                    label={`P${index + 1}`}
                    color={index === 0 ? 'primary' : 'default'}
                    sx={{ mr: 1, minWidth: 36 }}
                  />
                  <ListItemText
                    primary={nodeName}
                    slotProps={{
                      primary: { noWrap: true, variant: 'body2' },
                    }}
                    sx={{ pr: 12 }}
                  />
                </ListItem>
              ))
            )}
          </List>
        </Box>

        <Divider />

        <Box>
          <Stack
            direction="row"
            sx={{ alignItems: 'center', justifyContent: 'space-between', mb: 0.75 }}
          >
            <Typography variant="subtitle2">
              {t('proxies.page.failover.selectNodes')}
            </Typography>
            <TextField
              size="small"
              placeholder={t('proxies.page.tooltips.filter')}
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              sx={{ width: 200 }}
            />
          </Stack>
          <List
            dense
            sx={{
              maxHeight: 160,
              overflow: 'auto',
              border: 1,
              borderColor: 'divider',
              borderRadius: 1,
              p: 0,
            }}
          >
            {filteredMembers.map((name) => {
              const checked = selectedSet.has(name)
              return (
                <ListItemButton
                  key={name}
                  dense
                  onClick={() => toggleNode(name)}
                >
                  <Checkbox
                    edge="start"
                    size="small"
                    checked={checked}
                    tabIndex={-1}
                    disableRipple
                  />
                  <ListItemText
                    primary={name}
                    slotProps={{
                      primary: { noWrap: true, variant: 'body2' },
                    }}
                  />
                </ListItemButton>
              )
            })}
          </List>
        </Box>

        <Stack direction={{ xs: 'column', sm: 'row' }} spacing={1.5}>
          <TextField
            size="small"
            type="number"
            label={t('proxies.page.failover.intervalSecs')}
            value={intervalInput}
            onChange={(e) => setIntervalInput(e.target.value)}
            sx={{ flex: 1 }}
          />
          <TextField
            size="small"
            type="number"
            label={t('proxies.page.failover.timeoutMs')}
            value={timeoutInput}
            onChange={(e) => setTimeoutInput(e.target.value)}
            sx={{ flex: 1 }}
          />
        </Stack>

        <TextField
          size="small"
          label={t('proxies.page.failover.testUrl')}
          placeholder="http://cp.cloudflare.com/generate_204"
          value={policy.testUrl ?? ''}
          onChange={(e) =>
            setPolicy((prev) => ({ ...prev, testUrl: e.target.value }))
          }
          fullWidth
        />
      </Stack>
    </BaseDialog>
  )
}
