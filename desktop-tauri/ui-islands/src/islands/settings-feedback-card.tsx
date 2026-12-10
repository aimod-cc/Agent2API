import * as React from 'react'
import {
  Button,
  Card,
  CardContent,
  CardHeader,
  CardTitle,
  Item,
  ItemActions,
  ItemContent,
  ItemDescription,
  ItemTitle,
} from '@ui'
import { t } from '../i18n'
import { openExternal } from './settings-model'
import { ExternalLinkIcon } from './update-card-view'

/**
 * 三个反馈入口，指向仓库里预设好模板的 GitHub issue 表单。
 * 用系统默认浏览器打开：应用内 webview 打开会白屏，且提交 issue 需要用户自己的 GitHub 登录态。
 */
const FEEDBACK_LINKS = [
  {
    title: t('问题反馈'),
    desc: t('遇到 Bug、报错或异常行为'),
    cta: t('去反馈'),
    url: 'https://github.com/aimod-cc/Agent2API/issues/new?template=bug_report.yml',
  },
  {
    title: t('功能建议'),
    desc: t('想要的新功能或改进想法'),
    cta: t('提建议'),
    url: 'https://github.com/aimod-cc/Agent2API/issues/new?template=feature_request.yml',
  },
  {
    title: t('请求提供商 / 模型支持'),
    desc: t('希望接入新的提供商或模型'),
    cta: t('去申请'),
    url: 'https://github.com/aimod-cc/Agent2API/issues/new?template=provider_request.yml',
  },
] as const

export function FeedbackCard() {
  return (
    <Card render={<section />} id='settings-feedback-card'>
      <CardHeader>
        <CardTitle>{t('反馈与需求')}</CardTitle>
      </CardHeader>
      <CardContent className='flex flex-col gap-3'>
        <p className='m-0 text-[12px] leading-relaxed text-muted-foreground'>
          {t('点下面的入口会用系统默认浏览器打开 GitHub 的对应表单（需要 GitHub 账号，模板已预设好，填完直接提交即可）。')}
        </p>
        <div className='flex flex-col gap-2'>
          {FEEDBACK_LINKS.map(item => (
            <Item
              key={item.url}
              variant='outline'
              size='sm'
              className='bg-surface-inset/60 px-3.5 py-2.5'
            >
              <ItemContent>
                <ItemTitle className='text-[13px] font-medium'>{item.title}</ItemTitle>
                <ItemDescription>{item.desc}</ItemDescription>
              </ItemContent>
              <ItemActions>
                <Button variant='outline' size='sm' onClick={() => void openExternal(item.url)}>
                  {item.cta}
                  <ExternalLinkIcon />
                </Button>
              </ItemActions>
            </Item>
          ))}
        </div>
      </CardContent>
    </Card>
  )
}
